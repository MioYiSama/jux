use super::{child, fix, has_comment, simple_reference, text, tokens};
use crate::context::LintContext;
use jux_diagnostics::Applicability;
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

pub(super) fn check(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    match node.kind() {
        K::AssignExpr => {
            let parts: Vec<_> = node.children().collect();
            if parts.len() == 2
                && node.child_tokens().any(|t| t.kind() == K::Eq)
                && simple_reference(&parts[0])
                && text(&parts[0], ctx.source) == text(&parts[1], ctx.source)
            {
                ctx.emit(
                    "correctness/self-assignment",
                    node.text_range(),
                    "assignment to itself",
                    None,
                );
            }
        }
        K::BinaryExpr => binary(node, ctx),
        K::CallExpr => self_equals(node, ctx),
        K::ReturnStmt | K::ThrowStmt | K::BreakStmt | K::ContinueStmt => abrupt(node, ctx),
        K::IfStmt => {
            if let Some(condition) = node.children().next()
                && let Some(parent) = node.parent().filter(|p| p.kind() == K::IfStmt)
                && parent.children().count() == 3
                && parent.children().last().as_ref() == Some(node)
                && parent.children().next().is_some_and(|prev| {
                    side_effect_free(&condition)
                        && text(&prev, ctx.source) == text(&condition, ctx.source)
                })
            {
                ctx.emit(
                    "correctness/duplicate-branch-condition",
                    condition.text_range(),
                    "duplicate branch condition",
                    None,
                );
            }
        }
        K::NewExpr => {
            let ty = child(node, K::ClassType);
            let args = child(node, K::ArgList);
            if let (Some(ty), Some(args)) = (ty, args) {
                let name = text(&ty, ctx.source);
                if matches!(
                    name,
                    "Boolean"
                        | "Byte"
                        | "Short"
                        | "Integer"
                        | "Long"
                        | "Float"
                        | "Double"
                        | "Character"
                ) && args.children().count() == 1
                {
                    let replacement = format!("{name}.valueOf{}", text(&args, ctx.source));
                    let suggestion = (!has_comment(node) && child(node, K::ClassBody).is_none())
                        .then(|| {
                            fix(
                                ctx,
                                node.text_range(),
                                replacement,
                                "Use valueOf (may change identity or resolve a shadowed type)",
                                Applicability::Unsafe,
                            )
                        });
                    ctx.emit(
                        "correctness/instantiating-boxed-primitive",
                        node.text_range(),
                        "boxed primitive constructor is deprecated",
                        suggestion,
                    );
                }
            }
        }
        _ => {}
    }
}

fn abrupt(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let code = match node.kind() {
        K::BreakStmt | K::ContinueStmt => {
            if !jump_exits_finally(node) {
                return;
            }
            "correctness/jump-in-finally"
        }
        K::ReturnStmt | K::ThrowStmt => {
            let in_finally = node
                .ancestors()
                .skip(1)
                .take_while(|n| {
                    !matches!(
                        n.kind(),
                        K::LambdaExpr | K::MethodDecl | K::ConstructorDecl | K::ClassDecl
                    )
                })
                .any(|n| n.kind() == K::FinallyClause);
            if !in_finally {
                return;
            }
            if node.kind() == K::ReturnStmt {
                "correctness/return-in-finally"
            } else {
                "correctness/throw-in-finally"
            }
        }
        _ => return,
    };
    ctx.emit(
        code,
        node.text_range(),
        "abrupt completion in finally can discard an exception",
        None,
    );
}

fn is_loop(kind: K) -> bool {
    matches!(
        kind,
        K::ForStmt | K::EnhancedForStmt | K::WhileStmt | K::DoWhileStmt
    )
}

fn jump_exits_finally(node: &SyntaxNode) -> bool {
    let label = node.child_tokens().find(|token| token.kind() == K::Ident);
    let label_text = label.as_ref().and_then(SyntaxToken::identifier_text);
    let mut crossed_finally = false;
    for ancestor in node.ancestors().skip(1) {
        match ancestor.kind() {
            K::LambdaExpr | K::MethodDecl | K::ConstructorDecl | K::ClassDecl => return false,
            K::FinallyClause => crossed_finally = true,
            K::LabeledStmt if label_text.is_some() => {
                let target_label = ancestor
                    .child_tokens()
                    .find(|token| token.kind() == K::Ident);
                if target_label
                    .as_ref()
                    .and_then(SyntaxToken::identifier_text)
                    .as_deref()
                    == label_text.as_deref()
                {
                    return crossed_finally
                        && (node.kind() == K::BreakStmt
                            || ancestor
                                .children()
                                .next()
                                .is_some_and(|child| is_loop(child.kind())));
                }
            }
            kind if label_text.is_none()
                && (is_loop(kind) || (node.kind() == K::BreakStmt && kind == K::SwitchStmt)) =>
            {
                return crossed_finally;
            }
            _ => {}
        }
    }
    false
}

fn self_equals(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let children: Vec<_> = node.children().collect();
    if let [receiver, args] = children.as_slice()
        && receiver.kind() == K::FieldAccessExpr
        && text(receiver, ctx.source).ends_with(".equals")
        && let (Some(base), Some(arg)) = (receiver.children().next(), args.children().next())
        && simple_reference(&base)
        && text(&base, ctx.source) == text(&arg, ctx.source)
        && args.children().count() == 1
    {
        ctx.emit(
            "correctness/self-comparison",
            node.text_range(),
            "value compared with itself",
            None,
        );
    }
}

fn binary(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let parts: Vec<_> = node.children().collect();
    let [left, right] = parts.as_slice() else {
        return;
    };
    let Some(op) = node.child_tokens().next() else {
        return;
    };
    let l = text(left, ctx.source);
    let r = text(right, ctx.source);
    let equality = matches!(op.kind(), K::EqEq | K::BangEq);
    // `x != x` is the standard NaN-detection idiom for floating-point values.
    // Without semantic types the rule cannot prove integral operands, so `!=`
    // is excluded; equality and ordering self-comparisons remain reported.
    if matches!(op.kind(), K::EqEq | K::Lt | K::LtEq | K::Gt | K::GtEq)
        && simple_reference(left)
        && l == r
    {
        ctx.emit(
            "correctness/self-comparison",
            node.text_range(),
            "value compared with itself",
            None,
        );
    }
    if matches!(op.kind(), K::AmpAmp | K::PipePipe) && simple_reference(left) && l == r {
        ctx.emit(
            "correctness/duplicate-branch-condition",
            node.text_range(),
            "duplicate boolean condition",
            None,
        );
    }
    if equality {
        nan_comparison(node, ctx, op.kind(), l, r);
        let literal = |n: &SyntaxNode| {
            n.kind() == K::LiteralExpr
                && tokens(n).any(|t| matches!(t.kind(), K::StringLiteral | K::TextBlockLiteral))
        };
        if literal(left) ^ literal(right) {
            let (lit, val) = if literal(left) { (l, r) } else { (r, l) };
            let neg = if op.kind() == K::BangEq { "!" } else { "" };
            let suggestion = (!has_comment(node)).then(|| {
                fix(
                    ctx,
                    node.text_range(),
                    format!("{neg}{lit}.equals({val})"),
                    "Compare string contents (changes reference equality)",
                    Applicability::Unsafe,
                )
            });
            ctx.emit(
                "correctness/string-literal-equality",
                node.text_range(),
                "string literal compared by reference",
                suggestion,
            );
        }
    }
    if matches!(op.kind(), K::Slash | K::Percent)
        && definitely_integer(left)
        && integer_zero_literal(right, ctx.source)
    {
        ctx.emit(
            "correctness/division-by-zero-literal",
            right.text_range(),
            "integer division by zero",
            None,
        );
    }
    if matches!(op.kind(), K::Shl | K::Shr | K::Ushr)
        && integer_literal(r).is_some_and(|n| !(0..64).contains(&n))
    {
        ctx.emit(
            "correctness/impossible-shift-amount",
            right.text_range(),
            "shift distance is masked by Java",
            None,
        );
    }
}

fn nan_comparison(node: &SyntaxNode, ctx: &mut LintContext<'_>, op: K, l: &str, r: &str) {
    if matches!(l, "Double.NaN" | "Float.NaN") || matches!(r, "Double.NaN" | "Float.NaN") {
        let (nan, value) = if l.ends_with(".NaN") { (l, r) } else { (r, l) };
        let ty = nan.trim_end_matches(".NaN");
        let neg = if op == K::BangEq { "!" } else { "" };
        let suggestion = (!has_comment(node)).then(|| {
            fix(
                ctx,
                node.text_range(),
                format!("{neg}{ty}.isNaN({value})"),
                "Use isNaN (changes comparison semantics and may resolve a shadowed type)",
                Applicability::Unsafe,
            )
        });
        ctx.emit(
            "correctness/float-nan-comparison",
            node.text_range(),
            "NaN equality comparisons do not test for NaN",
            suggestion,
        );
    }
}

fn side_effect_free(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::NameExpr
            | K::ThisExpr
            | K::LiteralExpr
            | K::ParenExpr
            | K::BinaryExpr
            | K::FieldAccessExpr
    ) && node.children().all(|child| side_effect_free(&child))
}

fn is_integer_primitive(node: &SyntaxNode) -> bool {
    node.kind() == K::PrimitiveType
        && tokens(node).any(|token| {
            matches!(
                token.kind(),
                K::ByteKw | K::ShortKw | K::CharKw | K::IntKw | K::LongKw
            )
        })
}

/// Returns true when the expression is provably an integer from syntax alone.
///
/// Identifiers and field accesses are deliberately excluded because the syntax
/// linter has no type information; a later semantic tier can refine them.
fn definitely_integer(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::LiteralExpr => node
            .first_token()
            .is_some_and(|token| token.kind() == K::IntLiteral),
        K::ParenExpr => node
            .children()
            .next()
            .is_some_and(|inner| definitely_integer(&inner)),
        K::PrefixExpr => {
            matches!(
                node.first_token().map(|token| token.kind()),
                Some(K::Plus | K::Minus | K::Tilde)
            ) && node
                .children()
                .next()
                .is_some_and(|inner| definitely_integer(&inner))
        }
        K::CastExpr => {
            child(node, K::PrimitiveType).is_some_and(|ty| is_integer_primitive(&ty))
                && node.children().nth(1).is_some()
        }
        K::BinaryExpr => {
            let mut operands = node.children();
            let (Some(left), Some(right)) = (operands.next(), operands.next()) else {
                return false;
            };
            operands.next().is_none()
                && node.child_tokens().any(|token| {
                    matches!(
                        token.kind(),
                        K::Plus
                            | K::Minus
                            | K::Star
                            | K::Slash
                            | K::Percent
                            | K::Amp
                            | K::Pipe
                            | K::Caret
                            | K::Shl
                            | K::Shr
                            | K::Ushr
                    )
                })
                && definitely_integer(&left)
                && definitely_integer(&right)
        }
        _ => false,
    }
}

fn integer_zero_literal(node: &SyntaxNode, source: &str) -> bool {
    match node.kind() {
        K::LiteralExpr => {
            node.first_token()
                .is_some_and(|token| token.kind() == K::IntLiteral)
                && integer_literal(text(node, source)) == Some(0)
        }
        K::ParenExpr => node
            .children()
            .next()
            .is_some_and(|inner| integer_zero_literal(&inner, source)),
        K::PrefixExpr => {
            matches!(
                node.first_token().map(|token| token.kind()),
                Some(K::Plus | K::Minus)
            ) && node
                .children()
                .next()
                .is_some_and(|inner| integer_zero_literal(&inner, source))
        }
        _ => false,
    }
}

fn integer_literal(raw: &str) -> Option<i64> {
    let value = raw.trim_end_matches(['l', 'L']).replace('_', "");
    let (negative, digits) = value
        .strip_prefix('-')
        .map_or((false, value.as_str()), |s| (true, s));
    let (radix, digits) = if let Some(s) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, s)
    } else if let Some(s) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (2, s)
    } else if digits.len() > 1 && digits.starts_with('0') {
        (8, &digits[1..])
    } else {
        (10, digits)
    };
    let number = i64::from_str_radix(digits, radix).ok()?;
    if negative {
        number.checked_neg()
    } else {
        Some(number)
    }
}

use super::{child, fix, has_comment, is_type, method_name, text, tokens};
use crate::context::{ImportKind, LintContext};
use jux_base::{Utf8Offset, Utf8Range};
use jux_diagnostics::{Applicability, CodeFix};
use jux_syntax::{SyntaxKind as K, SyntaxNode};

pub(super) fn check(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    match node.kind() {
        K::ImportDecl => import(node, ctx),
        K::Modifiers => modifiers(node, ctx),
        K::EmptyDecl => {
            let suggestion = fix(
                ctx,
                node.text_range(),
                "",
                "Remove redundant semicolon",
                Applicability::Safe,
            );
            ctx.emit(
                "style/unnecessary-semicolon",
                node.text_range(),
                "unnecessary semicolon",
                Some(suggestion),
            );
        }
        K::EmptyStmt if node.parent().is_some_and(|p| p.kind() == K::Block) => {
            let suggestion = fix(
                ctx,
                node.text_range(),
                "",
                "Remove redundant semicolon",
                Applicability::Safe,
            );
            ctx.emit(
                "style/unnecessary-semicolon",
                node.text_range(),
                "unnecessary semicolon",
                Some(suggestion),
            );
        }
        K::VarDeclarator | K::Param => variable(node, ctx),
        K::FieldDecl | K::LocalVarDeclStmt => {
            if node
                .children()
                .filter(|n| n.kind() == K::VarDeclarator)
                .count()
                > 1
            {
                ctx.emit(
                    "style/multiple-variable-declarations",
                    node.text_range(),
                    "multiple variables in one declaration",
                    None,
                );
            }
        }
        K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl | K::AnnotationDecl => {
            type_declaration(node, ctx);
        }
        K::MethodDecl => {
            if let Some(name) = method_name(node)
                && !valid_name(&name, false, false)
            {
                ctx.emit(
                    "style/member-and-local-naming-convention",
                    node.text_range(),
                    "method name should use lower camel case",
                    None,
                );
            }
        }
        K::IfStmt => boolean_return(node, ctx),
        K::NewExpr => diamond(node, ctx),
        K::BinaryExpr => boolean(node, ctx),
        K::CallExpr => console_output(node, ctx),
        _ => {}
    }
}

fn variable(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let dims: Vec<_> = node
        .children()
        .filter(|n| n.kind() == K::ArrayDim)
        .collect();
    if !dims.is_empty() {
        let declaration = if node.kind() == K::Param {
            Some(node.clone())
        } else {
            node.parent()
        };
        let suggestion = declaration.and_then(|decl| {
            if decl.kind() != K::Param
                && decl
                    .children()
                    .filter(|n| n.kind() == K::VarDeclarator)
                    .count()
                    != 1
            {
                return None;
            }
            if dims.iter().any(has_comment) {
                return None;
            }
            let ty = decl
                .children()
                .find(|n| matches!(n.kind(), K::PrimitiveType | K::ClassType | K::ArrayType))?;
            if ty.kind() == K::ArrayType
                || dims.iter().any(|dim| text(dim, ctx.source).contains('@'))
            {
                return None;
            }
            let suffix = dims.iter().map(|n| text(n, ctx.source)).collect::<String>();
            let mut edits = vec![jux_diagnostics::FileTextEdit::new(
                ctx.file_id,
                jux_diagnostics::TextEdit::insert(ty.text_range().end(), suffix),
            )];
            edits.extend(dims.iter().map(|dim| {
                jux_diagnostics::FileTextEdit::new(
                    ctx.file_id,
                    jux_diagnostics::TextEdit::delete(dim.text_range()),
                )
            }));
            Some(jux_diagnostics::CodeFix::safe(
                "Move array dimensions to the type",
                edits,
            ))
        });
        ctx.emit(
            "style/c-style-array-declarator",
            node.text_range(),
            "array dimensions follow the variable name",
            suggestion,
        );
    }
    if let Some(name) = node.child_tokens().find(|t| t.kind() == K::Ident) {
        naming(&name, false, is_constant(node), ctx);
    }
}

fn is_constant(node: &SyntaxNode) -> bool {
    if node.kind() != K::VarDeclarator {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() != K::FieldDecl {
        return false;
    }
    let Some(modifiers) = parent.children().find(|child| child.kind() == K::Modifiers) else {
        return false;
    };
    let mut is_static = false;
    let mut is_final = false;
    for token in modifiers.child_tokens() {
        match token.kind() {
            K::StaticKw => is_static = true,
            K::FinalKw => is_final = true,
            _ => {}
        }
    }
    is_static && is_final
}

fn type_declaration(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let mut after_keyword = false;
    for t in node.child_tokens() {
        if matches!(
            t.kind(),
            K::ClassKw | K::InterfaceKw | K::EnumKw | K::RecordKw
        ) {
            after_keyword = true;
        } else if after_keyword && t.kind() == K::Ident {
            naming(&t, true, false, ctx);
            break;
        }
    }
    if let Some(parent) = node.parent()
        && matches!(
            parent.kind(),
            K::CompilationUnit | K::CompactCompilationUnit
        )
        && parent
            .children()
            .find(|n| is_type(n.kind()))
            .is_some_and(|first| first != *node)
    {
        ctx.emit(
            "style/one-top-level-type",
            node.text_range(),
            "multiple top-level types",
            None,
        );
    }
}

const PREFIX_PRECEDENCE: u8 = 25;
const POSTFIX_PRECEDENCE: u8 = 27;

fn boolean_operand(expr: &SyntaxNode, source: &str, negate: bool) -> (String, u8) {
    let mut inner = expr.clone();
    while inner.kind() == K::ParenExpr {
        let mut children = inner.children();
        let Some(child) = children.next() else {
            break;
        };
        if children.next().is_some() {
            break;
        }
        inner = child;
    }
    let raw = text(&inner, source);
    if negate {
        let wrapped = expression_precedence(&inner) < PREFIX_PRECEDENCE;
        let value = if wrapped {
            format!("!({raw})")
        } else {
            format!("!{raw}")
        };
        (value, PREFIX_PRECEDENCE)
    } else {
        (raw.to_owned(), expression_precedence(&inner))
    }
}

fn binary_precedence(node: &SyntaxNode) -> u8 {
    node.child_tokens()
        .find_map(|token| match token.kind() {
            K::PipePipe => Some(5),
            K::AmpAmp => Some(7),
            K::Pipe => Some(9),
            K::Caret => Some(11),
            K::Amp => Some(13),
            K::EqEq | K::BangEq => Some(15),
            K::Lt | K::Gt | K::LtEq | K::GtEq => Some(17),
            K::Shl | K::Shr | K::Ushr => Some(19),
            K::Plus | K::Minus => Some(21),
            K::Star | K::Slash | K::Percent => Some(23),
            _ => None,
        })
        .unwrap_or(0)
}

fn expression_precedence(node: &SyntaxNode) -> u8 {
    match node.kind() {
        K::AssignExpr => 2,
        K::LambdaExpr => 3,
        K::TernaryExpr => 4,
        K::BinaryExpr => binary_precedence(node),
        K::InstanceofExpr => 17,
        K::PrefixExpr | K::CastExpr => PREFIX_PRECEDENCE,
        K::PostfixExpr
        | K::FieldAccessExpr
        | K::CallExpr
        | K::ArrayAccessExpr
        | K::MethodRefExpr
        | K::TemplateExpr => POSTFIX_PRECEDENCE,
        K::NameExpr
        | K::LiteralExpr
        | K::ThisExpr
        | K::SuperExpr
        | K::ClassLiteralExpr
        | K::NewExpr
        | K::NewArrayExpr
        | K::ArrayInit
        | K::SwitchExpr
        | K::ParenExpr => 30,
        _ => 0,
    }
}

fn needs_outer_parens(node: &SyntaxNode, precedence: u8) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        K::ParenExpr
        | K::ReturnStmt
        | K::ThrowStmt
        | K::YieldStmt
        | K::AssertStmt
        | K::ExprStmt
        | K::VarDeclarator
        | K::IfStmt
        | K::WhileStmt
        | K::DoWhileStmt
        | K::ForStmt
        | K::ForInit
        | K::ForUpdate
        | K::EnhancedForStmt
        | K::SwitchStmt
        | K::SwitchExpr
        | K::SynchronizedStmt
        | K::Resource
        | K::LambdaExpr
        | K::ArgList
        | K::ArrayInit
        | K::ArrayDim
        | K::AnnotationElemPair
        | K::AnnotationArrayInit
        | K::AnnotationArgList
        | K::DefaultValue
        | K::SwitchRule => false,
        K::BinaryExpr => {
            let parent_precedence = binary_precedence(&parent);
            let is_right = parent.children().nth(1).is_some_and(|child| child == *node);
            if is_right {
                precedence <= parent_precedence
            } else {
                precedence < parent_precedence
            }
        }
        K::InstanceofExpr => precedence < 17,
        K::PrefixExpr | K::CastExpr => precedence < PREFIX_PRECEDENCE,
        K::PostfixExpr
        | K::FieldAccessExpr
        | K::CallExpr
        | K::MethodRefExpr
        | K::TemplateExpr
        | K::ClassLiteralExpr
        | K::NewExpr => precedence < POSTFIX_PRECEDENCE,
        K::ArrayAccessExpr => {
            let is_index = parent.children().nth(1).is_some_and(|child| child == *node);
            !is_index && precedence < POSTFIX_PRECEDENCE
        }
        K::TernaryExpr => match parent.children().position(|child| child == *node) {
            Some(0) => precedence <= 4,
            Some(1) => false,
            Some(2) => precedence < 3,
            _ => true,
        },
        K::AssignExpr => {
            let is_rhs = parent.children().nth(1).is_some_and(|child| child == *node);
            !is_rhs
        }
        K::CaseLabelElem | K::Guard => precedence < 4,
        _ => true,
    }
}

fn boolean_return(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let children: Vec<_> = node.children().collect();
    if let [condition, yes, no] = children.as_slice()
        && yes.kind() == K::ReturnStmt
        && no.kind() == K::ReturnStmt
    {
        let y = yes.children().next();
        let n = no.children().next();
        if let (Some(y), Some(n)) = (y, n) {
            let a = text(&y, ctx.source);
            let b = text(&n, ctx.source);
            if matches!((a, b), ("true", "false") | ("false", "true")) {
                let replacement = if a == "true" {
                    let (value, _) = boolean_operand(condition, ctx.source, false);
                    format!("return {value};")
                } else {
                    let (value, _) = boolean_operand(condition, ctx.source, true);
                    format!("return {value};")
                };
                let suggestion = if has_comment(node) {
                    None
                } else {
                    Some(fix(
                        ctx,
                        node.text_range(),
                        replacement,
                        "Return condition directly (may affect conversion semantics)",
                        Applicability::Unsafe,
                    ))
                };
                ctx.emit(
                    "style/redundant-boolean-literal",
                    node.text_range(),
                    "conditional returns boolean literals",
                    suggestion,
                );
            }
        }
    }
}

fn console_output(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    if node.children().next().is_some_and(|n| {
        matches!(
            text(&n, ctx.source),
            "System.out.print"
                | "System.out.println"
                | "System.out.printf"
                | "System.err.print"
                | "System.err.println"
                | "System.err.printf"
                | "java.lang.System.out.print"
                | "java.lang.System.out.println"
                | "java.lang.System.err.print"
                | "java.lang.System.err.println"
        )
    }) {
        ctx.emit(
            "restriction/no-system-print",
            node.text_range(),
            "direct console output",
            None,
        );
    }
}

fn removal_range(node: &SyntaxNode, source: &str) -> Utf8Range {
    let text = node.text_range();
    let start = text.start().as_usize();
    let end = text.end().as_usize();
    let Some(prefix) = source.get(..start) else {
        return text;
    };
    let line_start = prefix.rfind(['\n', '\r']).map_or(0, |index| index + 1);
    let bytes = source.as_bytes();
    let mut remove_start = start;
    while remove_start > line_start && matches!(bytes.get(remove_start - 1), Some(b' ' | b'\t')) {
        remove_start -= 1;
    }
    let full_line = source
        .get(line_start..remove_start)
        .is_some_and(|prefix| prefix.trim().is_empty());
    let full_end = node.full_range().end().as_usize();
    let trailing = node
        .last_token()
        .map(|token| token.trailing_trivia())
        .unwrap_or_default();
    let newline = trailing
        .iter()
        .find(|piece| piece.kind() == K::Newline)
        .map(|piece| piece.range().start().as_usize());
    let comment = trailing
        .iter()
        .find(|piece| piece.kind().is_comment())
        .map(|piece| piece.range().start().as_usize());
    let remove_end = if full_line {
        if newline.is_some() || full_end >= source.len() {
            full_end
        } else if let Some(comment) = comment {
            comment
        } else {
            full_end
        }
    } else if let Some(newline) = newline {
        newline
    } else if full_end >= source.len() {
        full_end
    } else {
        end
    };
    let delete_start = if full_line { line_start } else { remove_start };
    match (
        Utf8Offset::try_from_usize(delete_start),
        Utf8Offset::try_from_usize(remove_end),
    ) {
        (Ok(start), Ok(end)) if start < end => Utf8Range::new(start, end),
        _ => text,
    }
}

fn removal_fix(
    ctx: &LintContext<'_>,
    node: &SyntaxNode,
    title: &str,
    applicability: Applicability,
) -> CodeFix {
    fix(
        ctx,
        removal_range(node, ctx.source),
        "",
        title,
        applicability,
    )
}

fn import(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let Some(parent) = node.parent() else { return };
    let Some(name_node) = child(node, K::QualifiedName) else {
        return;
    };
    let mut kind = ImportKind::Normal;
    let mut star = false;
    let mut semicolon = false;
    for token in node
        .children_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        match token.kind() {
            K::StaticKw => kind = ImportKind::Static,
            K::ModuleKw if kind != ImportKind::Static => kind = ImportKind::Module,
            K::Star => star = true,
            K::Semi => semicolon = true,
            _ => {}
        }
    }
    let mut name = String::new();
    let mut expect_ident = true;
    for token in tokens(&name_node) {
        if token.kind() != if expect_ident { K::Ident } else { K::Dot } {
            return;
        }
        name.push_str(token.text());
        expect_ident = !expect_ident;
    }
    if expect_ident || !semicolon {
        return;
    }
    if star {
        name.push_str(".*");
    }
    if star {
        ctx.emit(
            "restriction/avoid-star-import",
            node.text_range(),
            "wildcard import",
            None,
        );
    }
    let duplicate =
        ctx.is_enabled("style/duplicate-import") && !ctx.seen_imports.insert((kind, name.clone()));
    if duplicate {
        let suggestion = (!has_comment(node))
            .then(|| removal_fix(ctx, node, "Remove duplicate import", Applicability::Safe));
        ctx.emit(
            "style/duplicate-import",
            node.text_range(),
            "duplicate import",
            suggestion,
        );
    }
    if kind == ImportKind::Normal {
        import_type(&parent, node, &name, ctx);
    }
}

fn import_type(parent: &SyntaxNode, node: &SyntaxNode, name: &str, ctx: &mut LintContext<'_>) {
    if let Some(rest) = name.strip_prefix("java.lang.")
        && !rest.contains('.')
        && rest != "*"
    {
        let suggestion = (!has_comment(node)).then(|| {
            removal_fix(
                ctx,
                node,
                "Remove import (may change name resolution)",
                Applicability::Unsafe,
            )
        });
        ctx.emit(
            "style/java-lang-import",
            node.text_range(),
            "java.lang type is implicitly imported",
            suggestion,
        );
    }
    if let Some(pkg) = parent.children().find(|n| n.kind() == K::PackageDecl) {
        let package: String = tokens(&pkg)
            .filter(|t| !matches!(t.kind(), K::PackageKw | K::Semi))
            .map(|t| t.text().to_owned())
            .collect();
        if name
            .rsplit_once('.')
            .is_some_and(|(p, tail)| p == package && tail != "*")
        {
            let suggestion = (!has_comment(node)).then(|| {
                removal_fix(
                    ctx,
                    node,
                    "Remove import (may change name resolution)",
                    Applicability::Unsafe,
                )
            });
            ctx.emit(
                "style/same-package-import",
                node.text_range(),
                "type is in the same package",
                suggestion,
            );
        }
    }
}

fn rank(k: K) -> Option<usize> {
    Some(match k {
        K::PublicKw => 0,
        K::ProtectedKw => 1,
        K::PrivateKw => 2,
        K::AbstractKw => 3,
        K::DefaultKw => 4,
        K::StaticKw => 5,
        K::SealedKw => 6,
        K::NonSealedKw => 7,
        K::FinalKw => 8,
        K::TransientKw => 9,
        K::VolatileKw => 10,
        K::SynchronizedKw => 11,
        K::NativeKw => 12,
        K::StrictfpKw => 13,
        K::ValueKw => 14,
        _ => return None,
    })
}

fn modifiers(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let modifiers: Vec<_> = node.child_tokens().collect();
    let mut ranks = modifiers.iter().filter_map(|t| rank(t.kind()));
    if ranks.next().is_some_and(|first| {
        let mut previous = first;
        ranks.any(|current| {
            let inverted = previous > current;
            previous = current;
            inverted
        })
    }) {
        let suggestion = if modifiers.iter().all(|t| rank(t.kind()).is_some())
            && !has_comment(node)
            && node.children().next().is_none()
        {
            let mut sorted = modifiers.clone();
            sorted.sort_by_key(|t| rank(t.kind()));
            Some(fix(
                ctx,
                node.text_range(),
                sorted
                    .iter()
                    .map(jux_syntax::SyntaxToken::text)
                    .collect::<Vec<_>>()
                    .join(" "),
                "Order modifiers",
                Applicability::Safe,
            ))
        } else {
            None
        };
        ctx.emit(
            "style/modifier-order",
            node.text_range(),
            "modifiers are not in conventional order",
            suggestion,
        );
    }
    let Some(decl) = node.parent() else { return };
    let enclosing = decl.parent().and_then(|body| body.parent());
    let in_interface = enclosing
        .as_ref()
        .is_some_and(|n| matches!(n.kind(), K::InterfaceDecl | K::AnnotationDecl));
    let is_nested = decl
        .parent()
        .is_some_and(|p| matches!(p.kind(), K::ClassBody | K::EnumBody | K::AnnotationBody));
    let has_private = modifiers.iter().any(|t| t.kind() == K::PrivateKw);
    let has_static = modifiers.iter().any(|t| t.kind() == K::StaticKw);
    let has_default = node.child_tokens().any(|t| t.kind() == K::DefaultKw);
    for tok in modifiers {
        let redundant = match decl.kind() {
            K::MethodDecl if in_interface => {
                tok.kind() == K::PublicKw && !has_private
                    || tok.kind() == K::AbstractKw && !has_private && !has_static && !has_default
            }
            K::FieldDecl if in_interface => {
                matches!(tok.kind(), K::PublicKw | K::StaticKw | K::FinalKw)
            }
            K::EnumDecl | K::RecordDecl => {
                tok.kind() == K::FinalKw || (is_nested && tok.kind() == K::StaticKw)
            }
            K::InterfaceDecl | K::AnnotationDecl => is_nested && tok.kind() == K::StaticKw,
            _ => false,
        };
        if redundant {
            let suggestion = fix(
                ctx,
                tok.text_range(),
                "",
                "Remove redundant modifier",
                Applicability::Safe,
            );
            ctx.emit(
                "style/redundant-modifier",
                tok.text_range(),
                "modifier is implicit",
                Some(suggestion),
            );
        }
    }
}

fn diamond(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let Some(ty) = child(node, K::ClassType) else {
        return;
    };
    let Some(args) = ty
        .descendants()
        .find(|n| n.kind() == K::TypeArgList && n.children().next().is_some())
    else {
        return;
    };
    let Some(decl) = node
        .ancestors()
        .find(|n| matches!(n.kind(), K::FieldDecl | K::LocalVarDeclStmt))
    else {
        return;
    };
    if !decl
        .children()
        .any(|n| n.kind() == K::ClassType && n.descendants().any(|d| d.kind() == K::TypeArgList))
    {
        return;
    }
    let suggestion = (!has_comment(&args)).then(|| {
        fix(
            ctx,
            args.text_range(),
            "<>",
            "Use diamond (type inference can change overload resolution)",
            Applicability::Unsafe,
        )
    });
    ctx.emit(
        "style/explicit-diamond-type-args",
        args.text_range(),
        "explicit constructor type arguments",
        suggestion,
    );
}

fn boolean(node: &SyntaxNode, ctx: &mut LintContext<'_>) {
    let Some(op) = node.child_tokens().next() else {
        return;
    };
    if !matches!(op.kind(), K::EqEq | K::BangEq) {
        return;
    }
    let parts: Vec<_> = node.children().collect();
    let [left, right] = parts.as_slice() else {
        return;
    };
    let (expr, lit) = if matches!(text(left, ctx.source), "true" | "false") {
        (right, text(left, ctx.source))
    } else if matches!(text(right, ctx.source), "true" | "false") {
        (left, text(right, ctx.source))
    } else {
        return;
    };
    let negate = (lit == "false") ^ (op.kind() == K::BangEq);
    let commented = tokens(node).any(|token| {
        token
            .leading_trivia()
            .into_iter()
            .chain(token.trailing_trivia())
            .any(|trivia| trivia.kind().is_comment())
    });
    let suggestion = (!commented).then(|| {
        let (value, precedence) = boolean_operand(expr, ctx.source, negate);
        let replacement = if needs_outer_parens(node, precedence) {
            format!("({value})")
        } else {
            value
        };
        fix(
            ctx,
            node.text_range(),
            replacement,
            "Simplify boolean comparison (may affect boxed values)",
            Applicability::Unsafe,
        )
    });
    ctx.emit(
        "style/redundant-boolean-literal",
        node.text_range(),
        "comparison with boolean literal",
        suggestion,
    );
}

fn valid_name(name: &str, upper: bool, constant: bool) -> bool {
    let Some(first) = name.chars().next() else {
        return true;
    };
    if upper {
        first.is_uppercase()
    } else {
        first.is_lowercase()
            || first == '_'
            || (constant && name.chars().all(|c| !c.is_lowercase()))
    }
}
fn naming(tok: &jux_syntax::SyntaxToken, upper: bool, constant: bool, ctx: &mut LintContext<'_>) {
    if !valid_name(tok.text(), upper, constant) {
        let code = if upper {
            "style/type-naming-convention"
        } else {
            "style/member-and-local-naming-convention"
        };
        ctx.emit(
            code,
            tok.text_range(),
            "name does not follow Java naming conventions",
            None,
        );
    }
}

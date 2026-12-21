use super::{child, fix, has_comment, is_type, method_name, text, tokens};
use crate::context::{ImportKind, LintContext};
use jux_diagnostics::Applicability;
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

fn boolean_operand(expr: &SyntaxNode, source: &str, negate: bool) -> String {
    let raw = text(expr, source);
    if matches!(
        expr.kind(),
        K::NameExpr | K::FieldAccessExpr | K::CallExpr | K::ParenExpr
    ) {
        if negate {
            format!("!{raw}")
        } else {
            raw.to_owned()
        }
    } else if negate {
        format!("!({raw})")
    } else {
        format!("({raw})")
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
                    format!("return {};", text(condition, ctx.source))
                } else {
                    format!("return {};", boolean_operand(condition, ctx.source, true))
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
        let suggestion = if has_comment(node) {
            None
        } else {
            Some(fix(
                ctx,
                node.text_range(),
                "",
                "Remove duplicate import",
                Applicability::Safe,
            ))
        };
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
            fix(
                ctx,
                node.text_range(),
                "",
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
                fix(
                    ctx,
                    node.text_range(),
                    "",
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
        fix(
            ctx,
            node.text_range(),
            boolean_operand(expr, ctx.source, negate),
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

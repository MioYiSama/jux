//! Effective-final restrictions for guards and captured pattern variables.

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::{Check, pattern_scope};

impl Check<'_> {
    pub(super) fn pattern_effective_final(&mut self, root: &SyntaxNode) {
        for guard in root.descendants().filter(|n| n.kind() == K::Guard) {
            self.guard_captures(&guard);
        }
        for method in root
            .descendants()
            .filter(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
        {
            self.pattern_captures(&method);
        }
    }

    fn guard_captures(&mut self, guard: &SyntaxNode) {
        let Some(method) = guard
            .ancestors()
            .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
        else {
            return;
        };
        for reference in guard
            .descendants()
            .filter(|n| n.kind() == K::NameExpr && directly_in_guard(n, guard))
        {
            let text = reference.to_full_string();
            let name = text.trim();
            let Some(decl) = declaration(&method, guard, name) else {
                continue;
            };
            if decl.ancestors().any(|n| n == *guard) {
                continue;
            }
            if direct_assignment(&reference) {
                self.emit(
                    "semantic/guard-assignment",
                    "a guard cannot assign a local declared outside the guard",
                    reference.text_range(),
                );
            } else if !effectively_final(&method, &decl, name) {
                self.emit(
                    "semantic/non-final-guard-variable",
                    "a local referenced from a guard must be effectively final",
                    reference.text_range(),
                );
            }
        }
    }

    fn pattern_captures(&mut self, method: &SyntaxNode) {
        for pattern in method
            .descendants()
            .filter(|n| n.kind() == K::TypePattern && pattern_scope::belongs_to(n, method))
        {
            let Some(token) = pattern.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let name = token.text();
            let owner = pattern.ancestors().find(|n| {
                matches!(
                    n.kind(),
                    K::SwitchGroup
                        | K::SwitchRule
                        | K::IfStmt
                        | K::WhileStmt
                        | K::ForStmt
                        | K::TernaryExpr
                )
            });
            let in_owner = |node: &SyntaxNode| {
                owner
                    .as_ref()
                    .is_some_and(|scope| node.ancestors().any(|n| n == *scope))
            };
            let modified = method
                .descendants()
                .filter(|n| n.kind() == K::NameExpr && pattern_scope::belongs_to(n, method))
                .any(|reference| {
                    reference.to_full_string().trim() == name
                        && is_write(&reference)
                        && in_owner(&reference)
                        && pattern_scope::in_scope(&reference, name, method)
                });
            if !modified {
                continue;
            }
            for reference in method
                .descendants()
                .filter(|n| n.kind() == K::NameExpr && n.to_full_string().trim() == name)
            {
                if in_owner(&reference)
                    && captured(&reference, &pattern)
                    && pattern_scope::in_scope(&reference, name, method)
                {
                    self.emit(
                        "semantic/non-final-pattern-capture",
                        "a captured pattern variable must be effectively final",
                        reference.text_range(),
                    );
                }
            }
        }
    }
}

fn directly_in_guard(node: &SyntaxNode, guard: &SyntaxNode) -> bool {
    node.ancestors()
        .skip(1)
        .take_while(|n| n != guard)
        .all(|n| {
            !matches!(
                n.kind(),
                K::LambdaExpr | K::ClassBody | K::ClassDecl | K::MethodDecl
            )
        })
}

fn declaration(method: &SyntaxNode, guard: &SyntaxNode, name: &str) -> Option<SyntaxNode> {
    method
        .descendants()
        .filter(|n| {
            matches!(n.kind(), K::Param | K::VarDeclarator | K::TypePattern)
                && n.text_range().start() < guard.text_range().end()
                && n.child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == name)
                && pattern_scope::belongs_to(n, method)
                && declaration_visible(n, guard)
        })
        .max_by_key(|n| n.text_range().start())
}

fn declaration_visible(decl: &SyntaxNode, guard: &SyntaxNode) -> bool {
    match decl.kind() {
        K::Param => true,
        K::VarDeclarator => decl
            .parent()
            .and_then(|n| n.parent())
            .is_some_and(|scope| guard.ancestors().any(|a| a == scope)),
        K::TypePattern => {
            if decl.ancestors().any(|n| n == *guard) {
                return true;
            }
            decl.ancestors()
                .find(|n| n.kind() == K::SwitchLabel)
                .is_some_and(|label| guard.ancestors().any(|n| n == label))
        }
        _ => false,
    }
}

fn direct_assignment(reference: &SyntaxNode) -> bool {
    reference.parent().is_some_and(|parent| {
        parent.kind() == K::AssignExpr
            && parent
                .children()
                .next()
                .is_some_and(|lhs| lhs == *reference)
    })
}

fn is_write(reference: &SyntaxNode) -> bool {
    direct_assignment(reference)
        || reference.parent().is_some_and(|parent| {
            matches!(parent.kind(), K::PrefixExpr | K::PostfixExpr)
                && parent
                    .child_tokens()
                    .any(|t| matches!(t.kind(), K::PlusPlus | K::MinusMinus))
        })
}

fn effectively_final(method: &SyntaxNode, decl: &SyntaxNode, name: &str) -> bool {
    let initialized =
        decl.kind() != K::VarDeclarator || decl.child_tokens().any(|t| t.kind() == K::Eq);
    let group = (decl.kind() == K::TypePattern)
        .then(|| {
            decl.ancestors()
                .find(|n| matches!(n.kind(), K::SwitchGroup | K::SwitchRule))
        })
        .flatten();
    let writes = method
        .descendants()
        .filter(|n| {
            n.kind() == K::NameExpr
                && pattern_scope::belongs_to(n, method)
                && n.to_full_string().trim() == name
                && is_write(n)
                && group
                    .as_ref()
                    .is_none_or(|group| n.ancestors().any(|a| a == *group))
        })
        .count();
    writes <= usize::from(!initialized)
}

fn captured(reference: &SyntaxNode, declaration: &SyntaxNode) -> bool {
    reference
        .ancestors()
        .skip(1)
        .take_while(|n| !declaration.ancestors().any(|ancestor| ancestor == *n))
        .any(|n| {
            matches!(
                n.kind(),
                K::LambdaExpr | K::ClassBody | K::ClassDecl | K::RecordDecl
            )
        })
}

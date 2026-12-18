//! Pattern-variable declaration conflicts in boolean expressions and local scopes.

use std::collections::HashSet;

use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use super::{Check, pattern_scope};

impl Check<'_> {
    pub(super) fn pattern_bindings(&mut self, root: &SyntaxNode) {
        for node in root.descendants() {
            if node.kind() == K::VarDeclarator
                && node
                    .parent()
                    .is_some_and(|p| p.kind() == K::LocalVarDeclStmt)
                && let Some(token) = binding(&node)
                && let Some(method) = node
                    .ancestors()
                    .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
                && pattern_scope::in_scope(&node, token.text(), &method)
            {
                self.emit(
                    "semantic/pattern-variable-redeclared",
                    "local variable conflicts with a pattern variable in scope",
                    token.text_range(),
                );
            }
            if is_combination(&node) {
                self.combined_bindings(&node);
            }
            if node.kind() == K::TypePattern
                && let Some(token) = binding(&node)
                && local_in_scope(&node, token.text())
            {
                self.emit(
                    "semantic/pattern-variable-redeclared",
                    "pattern variable conflicts with an existing local variable",
                    token.text_range(),
                );
            }
        }
    }

    fn combined_bindings(&mut self, node: &SyntaxNode) {
        let mut previous = HashSet::new();
        for operand in node.children() {
            let mut bindings = Vec::new();
            introduced(&operand, &mut bindings);
            for token in &bindings {
                if previous.contains(token.text()) {
                    self.emit(
                        "semantic/pattern-binding-conflict",
                        "pattern variable is introduced by multiple operands",
                        token.text_range(),
                    );
                }
            }
            previous.extend(bindings.into_iter().map(|token| token.text().to_owned()));
        }
    }
}

fn binding(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.child_tokens().find(|token| token.kind() == K::Ident)
}

fn is_combination(node: &SyntaxNode) -> bool {
    node.kind() == K::TernaryExpr
        || node.kind() == K::BinaryExpr
            && node
                .child_tokens()
                .any(|token| matches!(token.kind(), K::AmpAmp | K::PipePipe))
}

fn introduced(node: &SyntaxNode, out: &mut Vec<SyntaxToken>) {
    match node.kind() {
        K::InstanceofExpr => {
            for pattern in node.descendants().filter(|n| n.kind() == K::TypePattern) {
                if let Some(token) = binding(&pattern) {
                    out.push(token);
                }
            }
        }
        K::ParenExpr | K::PrefixExpr | K::TernaryExpr => {
            for child in node.children() {
                introduced(&child, out);
            }
        }
        K::BinaryExpr if is_combination(node) => {
            for child in node.children() {
                introduced(&child, out);
            }
        }
        _ => {}
    }
}

fn local_in_scope(pattern: &SyntaxNode, name: &str) -> bool {
    for ancestor in pattern.ancestors().skip(1) {
        match ancestor.kind() {
            K::Block => {
                if ancestor.children().any(|stmt| {
                    stmt.kind() == K::LocalVarDeclStmt
                        && stmt.text_range().start() < pattern.text_range().start()
                        && stmt
                            .children()
                            .filter(|n| n.kind() == K::VarDeclarator)
                            .any(|decl| {
                                decl.child_tokens()
                                    .any(|token| token.kind() == K::Ident && token.text() == name)
                            })
                }) {
                    return true;
                }
            }
            K::MethodDecl | K::ConstructorDecl | K::LambdaExpr => {
                return ancestor
                    .children()
                    .filter(|n| n.kind() == K::ParamList || n.kind() == K::LambdaParamList)
                    .any(|params| {
                        params.children().any(|param| {
                            param
                                .child_tokens()
                                .any(|token| token.kind() == K::Ident && token.text() == name)
                        })
                    });
            }
            K::ClassDecl | K::RecordDecl | K::EnumDecl => return false,
            _ => {}
        }
    }
    false
}

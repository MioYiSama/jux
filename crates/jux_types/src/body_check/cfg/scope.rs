//! Lexical local scopes and jump targets.

use std::collections::HashSet;

use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Checker;

struct Target {
    label: Option<String>,
    breakable: bool,
    continuable: bool,
}

struct Scopes<'a, 'db> {
    checker: &'a mut Checker<'db>,
    locals: Vec<HashSet<String>>,
    targets: Vec<Target>,
    void_return: Option<bool>,
}

impl Scopes<'_, '_> {
    fn declare(&mut self, node: &SyntaxNode) {
        let Some(token) = node.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return;
        };
        let key = token.text();
        if self.locals.iter().any(|scope| scope.contains(key)) {
            self.checker.report(
                "type/duplicate-local",
                format!("variable {key} is already defined"),
                node,
                Severity::Error,
            );
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(key.to_owned());
        }
    }

    fn jump(&mut self, node: &SyntaxNode) {
        let label = node
            .child_tokens()
            .find(|t| t.kind() == K::Ident)
            .map(|t| t.text().to_owned());
        let found = self.targets.iter().rev().any(|target| {
            if let Some(label) = &label {
                target.label.as_ref() == Some(label)
                    && (node.kind() != K::ContinueStmt || target.continuable)
            } else if node.kind() == K::ContinueStmt {
                target.continuable
            } else {
                target.breakable
            }
        });
        if !found {
            self.checker.report(
                "type/invalid-jump",
                "no enclosing target for jump",
                node,
                Severity::Error,
            );
        }
    }

    fn visit_try(&mut self, node: &SyntaxNode) {
        self.locals.push(HashSet::new());
        for child in node
            .children()
            .filter(|n| matches!(n.kind(), K::ResourceSpec | K::Block))
        {
            self.visit(&child);
        }
        self.locals.pop();
        for child in node
            .children()
            .filter(|n| matches!(n.kind(), K::CatchClause | K::FinallyClause))
        {
            self.visit(&child);
        }
    }

    fn visit_binary(&mut self, node: &SyntaxNode) {
        // A flat addition chain has a linear-depth left spine.
        let mut pending = vec![node.clone()];
        while let Some(expr) = pending.pop() {
            if expr.kind() == K::BinaryExpr {
                pending.extend(expr.children());
            } else {
                self.visit(&expr);
            }
        }
    }
    fn visit(&mut self, node: &SyntaxNode) {
        match node.kind() {
            K::LocalTypeDeclStmt | K::ClassBody => return,
            K::BinaryExpr => return self.visit_binary(node),
            K::TryStmt => {
                self.visit_try(node);
                return;
            }
            K::BreakStmt | K::ContinueStmt => {
                self.jump(node);
                return;
            }
            K::ReturnStmt => {
                if let Some(is_void) = self.void_return
                    && node.children().any(|child| super::expression(&child)) == is_void
                {
                    self.checker.report(
                        "type/invalid-return",
                        "return value does not match the method",
                        node,
                        Severity::Error,
                    );
                }
            }
            K::VarDeclarator | K::LambdaParam | K::CatchParam => self.declare(node),
            _ => {}
        }
        let scoped = matches!(
            node.kind(),
            K::Block
                | K::LambdaExpr
                | K::ForStmt
                | K::EnhancedForStmt
                | K::CatchClause
                | K::SwitchBlock
        );
        if scoped {
            self.locals.push(HashSet::new());
        }
        if node.kind() == K::EnhancedForStmt {
            self.declare(node);
        }
        let saved_return = self.void_return;
        let saved_targets = (node.kind() == K::LambdaExpr).then(|| {
            self.void_return = None;
            std::mem::take(&mut self.targets)
        });
        let label = if node.kind() == K::LabeledStmt {
            node.child_tokens()
                .find(|t| t.kind() == K::Ident)
                .map(|t| t.text().to_owned())
        } else {
            None
        };
        if let Some(key) = &label
            && self
                .targets
                .iter()
                .any(|target| target.label.as_ref() == Some(key))
        {
            self.checker.report(
                "type/duplicate-label",
                format!("label {key} is already in use"),
                node,
                Severity::Error,
            );
        }
        let loop_node = matches!(
            node.kind(),
            K::WhileStmt | K::DoWhileStmt | K::ForStmt | K::EnhancedForStmt
        );
        let target = loop_node || matches!(node.kind(), K::SwitchStmt | K::LabeledStmt);
        if target {
            let labeled_loop = node.kind() == K::LabeledStmt
                && node.children().next().is_some_and(|child| {
                    matches!(
                        child.kind(),
                        K::WhileStmt | K::DoWhileStmt | K::ForStmt | K::EnhancedForStmt
                    )
                });
            self.targets.push(Target {
                label,
                breakable: loop_node || node.kind() == K::SwitchStmt,
                continuable: loop_node || labeled_loop,
            });
        }
        for child in node.children() {
            self.visit(&child);
        }
        if target {
            self.targets.pop();
        }
        if let Some(targets) = saved_targets {
            self.targets = targets;
            self.void_return = saved_return;
        }
        if scoped {
            self.locals.pop();
        }
    }
}

pub(super) fn analyze(
    checker: &mut Checker<'_>,
    root: &SyntaxNode,
    params: impl Iterator<Item = String>,
    void_return: Option<bool>,
) {
    let mut scopes = Scopes {
        checker,
        locals: vec![params.collect()],
        targets: Vec::new(),
        void_return,
    };
    scopes.visit(root);
}

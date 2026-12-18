//! Flow-sensitive scope of pattern variables introduced by boolean expressions.

use std::collections::HashSet;

use jux_syntax::{SyntaxKind as K, SyntaxNode};

use super::Check;

impl Check<'_> {
    pub(super) fn pattern_scope(&mut self, root: &SyntaxNode) {
        let fields: HashSet<_> = root
            .descendants()
            .filter(|n| n.kind() == K::FieldDecl)
            .flat_map(|field| {
                field
                    .children()
                    .filter(|n| n.kind() == K::VarDeclarator)
                    .collect::<Vec<_>>()
            })
            .filter_map(|decl| {
                decl.child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .map(|t| t.text().to_owned())
            })
            .collect();
        for method in root
            .descendants()
            .filter(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
        {
            self.pattern_method_scope(&method, &fields);
        }
    }

    fn pattern_method_scope(&mut self, method: &SyntaxNode, fields: &HashSet<String>) {
        let mut patterns = HashSet::new();
        let mut locals = fields.clone();
        for node in method.descendants().filter(|n| belongs_to(n, method)) {
            match node.kind() {
                K::TypePattern => {
                    if let Some(token) = node.child_tokens().find(|t| t.kind() == K::Ident) {
                        patterns.insert(token.text().to_owned());
                    }
                }
                K::VarDeclarator | K::Param | K::LambdaParam => {
                    if let Some(token) = node.child_tokens().find(|t| t.kind() == K::Ident) {
                        locals.insert(token.text().to_owned());
                    }
                }
                _ => {}
            }
        }
        if patterns.is_empty() {
            return;
        }
        for node in method
            .descendants()
            .filter(|n| n.kind() == K::NameExpr && belongs_to(n, method))
        {
            let text = node.to_full_string();
            let name = text.trim();
            if patterns.contains(name) && !locals.contains(name) && !in_scope(&node, name, method) {
                self.emit(
                    "semantic/pattern-variable-out-of-scope",
                    "pattern variable is not in scope here",
                    node.text_range(),
                );
            }
        }
    }
}

pub(super) fn belongs_to(node: &SyntaxNode, method: &SyntaxNode) -> bool {
    node.ancestors()
        .skip(1)
        .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
        .is_some_and(|owner| owner == *method)
}

fn has_pattern(node: &SyntaxNode, name: &str) -> bool {
    node.descendants()
        .filter(|n| n.kind() == K::TypePattern)
        .any(|pattern| {
            pattern
                .child_tokens()
                .any(|t| t.kind() == K::Ident && t.text() == name)
        })
}

fn introduced(node: &SyntaxNode, truth: bool, name: &str) -> bool {
    match node.kind() {
        K::InstanceofExpr => {
            truth
                && node.children().any(|child| match child.kind() {
                    K::TypePattern | K::RecordPattern => has_pattern(&child, name),
                    K::Guard => child.children().any(|expr| introduced(&expr, true, name)),
                    _ => false,
                })
        }
        K::ParenExpr => node
            .children()
            .next()
            .is_some_and(|n| introduced(&n, truth, name)),
        K::PrefixExpr if node.child_tokens().any(|t| t.kind() == K::Bang) => node
            .children()
            .next()
            .is_some_and(|n| introduced(&n, !truth, name)),
        K::BinaryExpr => introduced_binary(node, truth, name),
        K::TernaryExpr => introduced_conditional(node, truth, name),
        _ => false,
    }
}

fn introduced_binary(node: &SyntaxNode, truth: bool, name: &str) -> bool {
    let Some(op) = node
        .child_tokens()
        .find(|t| matches!(t.kind(), K::AmpAmp | K::PipePipe))
    else {
        return false;
    };
    let mut children = node.children();
    let (Some(left), Some(right)) = (children.next(), children.next()) else {
        return false;
    };
    let a = introduced(&left, truth, name);
    let b = introduced(&right, truth, name);
    if (op.kind() == K::AmpAmp) == truth {
        a || b
    } else {
        a && b
    }
}

fn introduced_conditional(node: &SyntaxNode, truth: bool, name: &str) -> bool {
    let mut children = node.children();
    let (Some(condition), Some(yes), Some(no)) =
        (children.next(), children.next(), children.next())
    else {
        return false;
    };
    let t = introduced(&yes, truth, name);
    let f = introduced(&no, truth, name);
    (t || introduced(&condition, true, name)) && f || (introduced(&condition, false, name) && t)
}

pub(super) fn in_scope(node: &SyntaxNode, name: &str, method: &SyntaxNode) -> bool {
    let mut child = node.clone();
    while let Some(parent) = child.parent() {
        if scope_from_parent(&parent, &child, name) {
            return true;
        }
        if parent == *method {
            break;
        }
        child = parent;
    }
    false
}

fn scope_from_parent(parent: &SyntaxNode, child: &SyntaxNode, name: &str) -> bool {
    match parent.kind() {
        K::BinaryExpr => {
            let Some(op) = parent
                .child_tokens()
                .find(|t| matches!(t.kind(), K::AmpAmp | K::PipePipe))
            else {
                return false;
            };
            let mut operands = parent.children();
            let (Some(left), Some(right)) = (operands.next(), operands.next()) else {
                return false;
            };
            *child == right && introduced(&left, op.kind() == K::AmpAmp, name)
        }
        K::TernaryExpr | K::IfStmt => {
            let mut parts = parent.children();
            let (Some(condition), Some(yes)) = (parts.next(), parts.next()) else {
                return false;
            };
            if *child == yes {
                introduced(&condition, true, name)
            } else {
                parts
                    .next()
                    .is_some_and(|no| *child == no && introduced(&condition, false, name))
            }
        }
        K::WhileStmt => {
            let mut parts = parent.children();
            let (Some(condition), Some(body)) = (parts.next(), parts.next()) else {
                return false;
            };
            *child == body && introduced(&condition, true, name)
        }
        K::ForStmt => {
            let condition = parent
                .children()
                .find(|n| !matches!(n.kind(), K::ForInit | K::ForUpdate | K::Block | K::ExprStmt));
            condition.is_some_and(|condition| {
                *child != condition
                    && child.kind() != K::ForInit
                    && introduced(&condition, true, name)
            })
        }
        K::InstanceofExpr if child.kind() == K::Guard => parent
            .children()
            .filter(|n| matches!(n.kind(), K::TypePattern | K::RecordPattern))
            .any(|n| has_pattern(&n, name)),
        K::CaseLabelElem if child.kind() == K::Guard => has_pattern(parent, name),
        K::SwitchLabel if child.kind() == K::Guard => parent
            .children()
            .filter(|n| n.kind() == K::CaseLabelElem)
            .any(|n| has_pattern(&n, name)),
        K::SwitchGroup | K::SwitchRule if child.kind() != K::SwitchLabel => {
            parent
                .children()
                .filter(|n| n.kind() == K::SwitchLabel)
                .any(|n| has_pattern(&n, name))
                || (parent.kind() == K::SwitchGroup && scope_after_if(parent, child, name))
        }
        K::Block => scope_after_if(parent, child, name),
        _ => false,
    }
}

fn scope_after_if(block: &SyntaxNode, child: &SyntaxNode, name: &str) -> bool {
    block.children().take_while(|n| n != child).any(|stmt| {
        let loop_stmt = if stmt.kind() == K::LabeledStmt {
            stmt.children().next().unwrap_or_else(|| stmt.clone())
        } else {
            stmt.clone()
        };
        if matches!(loop_stmt.kind(), K::WhileStmt | K::ForStmt | K::DoWhileStmt) {
            let condition = match loop_stmt.kind() {
                K::WhileStmt => loop_stmt.children().next(),
                K::DoWhileStmt => loop_stmt.children().last(),
                _ => loop_stmt.children().find(|n| {
                    !matches!(n.kind(), K::ForInit | K::ForUpdate | K::Block | K::ExprStmt)
                }),
            };
            return condition.is_some_and(|condition| introduced(&condition, false, name))
                && !loop_has_exiting_break(&loop_stmt, &stmt);
        }
        if stmt.kind() != K::IfStmt {
            return false;
        }
        let mut parts = stmt.children();
        let (Some(condition), Some(yes)) = (parts.next(), parts.next()) else {
            return false;
        };
        let no = parts.next();
        (terminates(&yes) && introduced(&condition, false, name))
            || (no.as_ref().is_some_and(terminates) && introduced(&condition, true, name))
    })
}

fn loop_has_exiting_break(loop_stmt: &SyntaxNode, labeled: &SyntaxNode) -> bool {
    let label = (labeled.kind() == K::LabeledStmt)
        .then(|| labeled.child_tokens().find(|t| t.kind() == K::Ident))
        .flatten();
    loop_stmt
        .descendants()
        .filter(|n| n.kind() == K::BreakStmt)
        .any(|brk| {
            if let Some(target) = brk.child_tokens().find(|t| t.kind() == K::Ident) {
                return label
                    .as_ref()
                    .is_some_and(|label| label.text() == target.text());
            }
            brk.ancestors()
                .skip(1)
                .find(|n| {
                    matches!(
                        n.kind(),
                        K::WhileStmt
                            | K::ForStmt
                            | K::EnhancedForStmt
                            | K::DoWhileStmt
                            | K::SwitchStmt
                            | K::SwitchExpr
                    )
                })
                .is_some_and(|target| target == *loop_stmt)
        })
}

fn terminates(node: &SyntaxNode) -> bool {
    match node.kind() {
        K::ReturnStmt | K::ThrowStmt | K::BreakStmt | K::ContinueStmt | K::YieldStmt => true,
        K::Block => node.children().last().is_some_and(|n| terminates(&n)),
        _ => false,
    }
}

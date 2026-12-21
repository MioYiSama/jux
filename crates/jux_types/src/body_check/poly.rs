//! Target-dependent lambda parameter and body checking (JLS §15.27).

use super::{
    Checker, Nullness, SyntaxKind, SyntaxNode, Ty, Value, expression, name, scoped_class,
    type_context, type_node,
};
use jux_diagnostics::Severity;

fn statement_expression(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::AssignExpr | SyntaxKind::CallExpr | SyntaxKind::NewExpr => true,
        SyntaxKind::PrefixExpr | SyntaxKind::PostfixExpr => node
            .child_tokens()
            .any(|token| matches!(token.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus)),
        _ => false,
    }
}

fn return_shapes(node: &SyntaxNode, bare: &mut bool, valued: &mut bool) {
    for child in node.children() {
        match child.kind() {
            SyntaxKind::LambdaExpr
            | SyntaxKind::LocalTypeDeclStmt
            | SyntaxKind::ClassDecl
            | SyntaxKind::RecordDecl
            | SyntaxKind::EnumDecl
            | SyntaxKind::InterfaceDecl
            | SyntaxKind::ClassBody => {}
            SyntaxKind::ReturnStmt => {
                if child.children().any(|n| expression(&n)) {
                    *valued = true;
                } else {
                    *bare = true;
                }
            }
            _ => return_shapes(&child, bare, valued),
        }
    }
}

pub(super) fn lambda_shape(body: &SyntaxNode) -> (bool, bool) {
    if body.kind() != SyntaxKind::Block {
        return (statement_expression(body), true);
    }
    let mut bare = false;
    let mut valued = false;
    return_shapes(body, &mut bare, &mut valued);
    let terminating = super::terminates(body)
        || body.children().last().is_some_and(|n| {
            valued
                && !n.descendants().any(|s| s.kind() == SyntaxKind::BreakStmt)
                && match n.kind() {
                    SyntaxKind::SwitchStmt => n
                        .descendants()
                        .any(|s| s.child_tokens().any(|t| t.kind() == SyntaxKind::DefaultKw)),
                    SyntaxKind::TryStmt | SyntaxKind::DoWhileStmt => n
                        .children()
                        .any(|s| s.kind() == SyntaxKind::Block && super::terminates(&s)),
                    SyntaxKind::ForStmt => n.children().all(|s| !expression(&s)),
                    _ => false,
                }
        })
        || body.children().last().is_some_and(|node| {
            node.kind() == SyntaxKind::WhileStmt
                && node
                    .children()
                    .find(expression)
                    .is_some_and(|condition| name(&condition) == "true")
                && !node
                    .descendants()
                    .any(|child| child.kind() == SyntaxKind::BreakStmt)
        });
    (!valued, !bare && terminating)
}

fn incompatible_lambda_parameter(
    cx: &crate::relation::Context<'_>,
    target: &Ty,
    formal: &Ty,
    declared: &Ty,
) -> bool {
    let wildcard = matches!(formal, Ty::Wildcard(_))
        || matches!(target, Ty::Named(_, args) if args.iter().any(|arg|matches!(arg,Ty::Wildcard(_))));
    let bound = if let Ty::Wildcard(Some((_, bound))) = formal {
        bound.as_ref()
    } else {
        formal
    };
    let forward = cx.strict(declared, bound);
    if wildcard {
        !forward && !cx.strict(bound, declared)
    } else {
        !forward || !cx.strict(bound, declared)
    }
}
impl Checker<'_> {
    pub(super) fn check_lambda(&mut self, node: &SyntaxNode, target: &Ty) {
        let file = self.body.file(self.db);
        let scope = Some(self.class);
        let cx = type_context(self.db, file, scope);
        if self.generic_reference_descriptor(target).is_some() {
            self.report(
                "type/incompatible-lambda",
                "a lambda cannot implement a generic function descriptor",
                node,
                Severity::Error,
            );
            return;
        }
        let local = self
            .has_local_types
            .then(|| super::invocation::local_descriptor(node, target))
            .flatten();
        let Some((formals, result)) = local.or_else(|| cx.functional(target)) else {
            let invalid = match target {
                Ty::Primitive(_) | Ty::Array(_) => true,
                Ty::Named(name, _) => {
                    scoped_class(self.db, file, scope, name).is_some()
                        || super::binary_type(self.db, file, name).is_some_and(|(_, shape)| {
                            shape.kind != jux_stub::TypeKind::Interface
                                || shape.implements.is_empty() && shape.extends.is_empty()
                        })
                }
                _ => false,
            };
            if invalid {
                self.report(
                    "type/incompatible-lambda",
                    "lambda target is not a functional interface",
                    node,
                    Severity::Error,
                );
            }
            return;
        };
        let params = node
            .children()
            .find(|n| n.kind() == SyntaxKind::LambdaParamList);
        let params: Vec<_> = params
            .as_ref()
            .unwrap_or(node)
            .children()
            .filter(|n| n.kind() == SyntaxKind::LambdaParam)
            .collect();
        if params.len() != formals.len()
            || params.iter().zip(&formals).any(|(param, formal)| {
                param.children().find(type_node).is_some_and(|ty| {
                    if ty.kind() == SyntaxKind::VarType {
                        return false;
                    }
                    incompatible_lambda_parameter(
                        &cx,
                        target,
                        formal,
                        &Ty::parse(&ty.to_full_string()),
                    )
                })
            })
        {
            self.report(
                "type/incompatible-lambda",
                "lambda parameters do not match the functional interface",
                node,
                Severity::Error,
            );
            return;
        }
        let Some(body) = node
            .children()
            .find(|n| expression(n) || n.kind() == SyntaxKind::Block)
        else {
            return;
        };
        // Lambda execution is deferred. Captured locals are visible but assigning
        // or closing one here cannot establish a fact in the enclosing method.
        let saved = self.vars.clone();
        for (param, ty) in params.iter().zip(formals) {
            let Some(token) = param.child_tokens().find(|t| t.kind() == SyntaxKind::Ident) else {
                continue;
            };
            self.vars.insert(
                token.text().to_owned(),
                Value {
                    ty: super::members::read_type(ty).to_string(),
                    nullness: Nullness::Unspecified,
                    definitely_null: false,
                    assigned: true,
                    explicit_nullable: false,
                    resource: false,
                    closed: false,
                    escaped: false,
                    present: false,
                    range: param.text_range(),
                },
            );
        }
        self.lambda_result(&body, &result);
        self.vars = saved;
    }

    fn lambda_result(&mut self, body: &SyntaxNode, result: &Ty) {
        let result_type = result.to_string();
        // A zero-arity lambda used to distinguish overloads may already have
        // been attributed. Reuse the exact expression facts for nested calls.
        if body.kind() == SyntaxKind::CallExpr
            && let Some((_, ty, n)) = self
                .result
                .expr_types
                .iter()
                .rev()
                .find(|(r, _, _)| *r == body.text_range())
        {
            if *result != Ty::Void {
                self.assignment(&ty.clone(), *n, &result_type, self.null_marked, body);
            }
            return;
        }
        if body.kind() == SyntaxKind::Block {
            let (void_compatible, value_compatible) = lambda_shape(body);
            if (*result == Ty::Void && !void_compatible)
                || (*result != Ty::Void && !value_compatible)
            {
                self.report(
                    "type/incompatible-lambda",
                    "lambda body is incompatible with the functional interface result",
                    body,
                    Severity::Error,
                );
            }
            let old_type = std::mem::replace(&mut self.return_type, result_type);
            let old_nonnull = std::mem::replace(&mut self.return_nonnull, self.null_marked);
            self.statement(body);
            self.return_nonnull = old_nonnull;
            self.return_type = old_type;
        } else if *result == Ty::Void {
            self.expr(body);
            if !statement_expression(body) {
                self.report(
                    "type/incompatible-lambda",
                    "void lambda requires a statement expression",
                    body,
                    Severity::Error,
                );
            }
        } else {
            let (actual, nullness) = self.target_expr(body, Some(&result_type));
            self.assignment(&actual, nullness, &result_type, self.null_marked, body);
        }
    }
}

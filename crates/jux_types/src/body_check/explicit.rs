//! Explicit type witnesses constrain candidates before overload selection (JLS 15.12.2).
use super::{
    CallSite, Checker, expression,
    members::{Hierarchy, Owner, param_name},
    name,
};
use crate::{infer_jls18, overload::Candidate, relation::Context, ty::Ty};
use jux_augment::class_members;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use std::collections::HashMap;

pub(super) fn witnesses(node: &SyntaxNode) -> Option<Vec<Ty>> {
    node.children()
        .find(|c| c.kind() == K::TypeArgList)
        .map(|list| list.children().map(|n| Ty::parse(&name(&n))).collect())
}

pub(super) fn bind(
    candidate: &mut Candidate,
    args: &[Ty],
    cx: &Context<'_>,
) -> Option<HashMap<String, Ty>> {
    if candidate.type_params.is_empty() {
        return Some(HashMap::new());
    }
    if args.len() != candidate.type_params.len()
        || args.iter().any(|arg| matches!(arg, Ty::Wildcard(_)))
    {
        return None;
    }
    let map: HashMap<_, _> = candidate
        .type_params
        .iter()
        .zip(args)
        .map(|(p, t)| (param_name(p).to_owned(), t.clone()))
        .collect();
    for (parameter, arg) in candidate.type_params.iter().zip(args) {
        if let Some((_, bounds)) = parameter.split_once(" extends ") {
            for bound in bounds.split('&') {
                let upper = infer_jls18::substitute(&Ty::parse(bound), &map);
                if !cx.strict(arg, &upper) {
                    return None;
                }
            }
        }
    }
    for p in &mut candidate.params {
        *p = infer_jls18::substitute(p, &map);
    }
    candidate.type_params.clear();
    Some(map)
}

impl Checker<'_> {
    pub(super) fn constructor_invocation(&mut self, node: &SyntaxNode) {
        let db = self.db;
        let args: Vec<_> = node
            .children()
            .find(|n| n.kind() == K::ArgList)
            .into_iter()
            .flat_map(|n| n.children())
            .filter(expression)
            .collect();
        let actual = self.argument_types(&args);
        let class = class_members(db, self.class);
        let owner = if node.child_tokens().any(|t| t.kind() == K::SuperKw)
            || node
                .children()
                .find(expression)
                .is_some_and(|callee| callee.kind() == K::SuperExpr)
        {
            let Some(base) = class.extends.first() else {
                return;
            };
            let Some(owner) =
                Owner::lookup(db, self.body.file(db), Some(self.class), &Ty::parse(base))
            else {
                return;
            };
            owner
        } else {
            Owner::source(db, self.class)
        };
        if !owner.shape().methods.iter().any(|m| m.constructor) {
            return;
        }
        let tree = Hierarchy::single(owner);
        let label = &tree.owners[0].shape().name;
        self.select(
            &CallSite {
                node,
                target: None,
                args: &args,
                actual: &actual,
                method_name: label,
                receiver_ty: "",
                discarded: false,
            },
            &tree,
            super::invocation::Invocation::Constructor { diamond: false },
        );
    }
}

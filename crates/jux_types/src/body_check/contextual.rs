//! Contextual conversions for casts, references and class creation expressions.

use super::members::{Hierarchy, Owner, param_name};
use super::{Checker, Nullness, Ty, expression, name, raw_type, type_node};
use crate::{infer_jls18, overload};
use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use std::collections::HashMap;

fn reference_result(
    receiver: &str,
    candidate: &overload::Candidate,
    m: &super::members::Method<'_>,
    actual: &[Ty],
    result: &Ty,
    witnesses: &HashMap<String, Ty>,
    cx: &crate::relation::Context<'_>,
) -> Option<Ty> {
    let decl = m.declaration;
    let arguments: Vec<_> = actual
        .iter()
        .cloned()
        .map(overload::Argument::Typed)
        .collect();
    let overload::Resolution::Unique(_, bindings) =
        overload::resolve_with(std::slice::from_ref(candidate), &arguments, cx)
    else {
        return None;
    };
    let ret = if decl.constructor {
        Ty::parse(receiver)
    } else {
        let ret = infer_jls18::substitute(&m.owner.read(&decl.return_type, Some(decl)), witnesses);
        let inferred = infer_jls18::infer_target(
            &candidate.type_params,
            &candidate.params,
            actual,
            cx,
            &ret,
            result,
        );
        infer_jls18::substitute(&ret, inferred.as_ref().unwrap_or(&bindings))
    };
    Some(ret)
}

fn reference_result_compatible(
    ret: &Ty,
    result: &Ty,
    method: &super::members::Method<'_>,
    lexical: &[&str],
    cx: &crate::relation::Context<'_>,
) -> bool {
    if *result == Ty::Void || cx.is_assignable(ret, result) {
        return true;
    }
    if *ret == Ty::Void {
        return false;
    }
    let variables: Vec<_> = method
        .owner
        .shape()
        .type_params
        .iter()
        .filter(|param| !lexical.contains(&param_name(param)))
        .cloned()
        .collect();
    if variables.is_empty() {
        return false;
    }
    infer_jls18::infer_with(
        &variables,
        std::slice::from_ref(result),
        std::slice::from_ref(ret),
        cx,
    )
    .is_some_and(|bindings| cx.is_assignable(ret, &infer_jls18::substitute(result, &bindings)))
}

fn reference_search(
    receiver: &str,
    methods: &[super::members::Method<'_>],
    candidates: &[ReferenceCandidate],
    actual: &[Ty],
    result: &Ty,
    lexical: &[&str],
    cx: &crate::relation::Context<'_>,
) -> Option<bool> {
    let signatures: Vec<_> = candidates
        .iter()
        .map(|candidate| candidate.signature.clone())
        .collect();
    let arguments: Vec<_> = actual
        .iter()
        .cloned()
        .map(overload::Argument::Typed)
        .collect();
    match overload::resolve_with(&signatures, &arguments, cx) {
        overload::Resolution::None => None,
        overload::Resolution::Ambiguous => Some(false),
        overload::Resolution::Unique(index, _) => {
            let candidate = &candidates[index];
            let method = &methods[candidate.index];
            Some(
                reference_result(
                    receiver,
                    &candidate.signature,
                    method,
                    actual,
                    result,
                    &candidate.witnesses,
                    cx,
                )
                .is_some_and(|ret| reference_result_compatible(&ret, result, method, lexical, cx)),
            )
        }
    }
}

struct ReferenceCandidate {
    index: usize,
    signature: overload::Candidate,
    witnesses: HashMap<String, Ty>,
}

type ReferenceCandidates = Vec<ReferenceCandidate>;

struct Reference<'a> {
    receiver: &'a str,
    receiver_text: &'a str,
    method: &'a str,
    args: &'a [Ty],
    result: &'a Ty,
    witnesses: Option<&'a [Ty]>,
    bound: bool,
    is_super: bool,
}

fn qualified_creation_type(node: &SyntaxNode) -> Option<String> {
    if node.kind() == K::ParenExpr {
        return qualified_creation_type(&node.children().find(expression)?);
    }
    if node.kind() != K::NewExpr {
        return None;
    }
    let ty = name(&node.children().find(type_node)?);
    match node.children().find(expression) {
        Some(qualifier) => Some(format!("{}.{ty}", qualified_creation_type(&qualifier)?)),
        None => Some(ty),
    }
}

fn array_constructor(
    receiver: &str,
    args: &[Ty],
    result: &Ty,
    cx: &crate::relation::Context<'_>,
) -> bool {
    args.len() == 1
        && cx.is_assignable(&args[0], &Ty::parse("int"))
        && (*result == Ty::Void || cx.is_assignable(&Ty::parse(receiver), result))
}

impl Checker<'_> {
    pub(super) fn qualified_self(&self, node: &SyntaxNode) -> (String, Nullness) {
        let scope = jux_augment::class_members(self.db, self.class);
        let qualifier = node.children().find(expression).map(|c| name(&c));
        let anonymous_base = qualifier
            .is_none()
            .then(|| {
                node.ancestors()
                    .find(|n| n.kind() == K::ClassBody)
                    .and_then(|body| body.parent())
                    .filter(|n| n.kind() == K::NewExpr)
                    .and_then(|creation| {
                        let base = name(&creation.children().find(type_node)?);
                        if base.ends_with("<>")
                            && let Some(decl) =
                                creation.parent().filter(|n| n.kind() == K::VarDeclarator)
                            && let Some(target) =
                                decl.parent().and_then(|n| n.children().find(type_node))
                        {
                            let target = name(&target);
                            let cx = self.invocation_context();
                            if cx.same_class(raw_type(&base), raw_type(&target)) {
                                return Some(target);
                            }
                        }
                        Some(base)
                    })
            })
            .flatten();
        let ty = if let Some(base) = anonymous_base {
            base
        } else if node.kind() == K::ThisExpr {
            qualifier.unwrap_or_else(|| {
                if scope.type_params.is_empty() {
                    scope.name.clone()
                } else {
                    Ty::Named(
                        scope.name.clone(),
                        scope
                            .type_params
                            .iter()
                            .map(|p| Ty::parse(param_name(p)))
                            .collect(),
                    )
                    .to_string()
                }
            })
        } else if let Some(q) = qualifier.as_ref()
            && let Some(parent) = scope
                .implements
                .iter()
                .chain(
                    (scope.kind == jux_stub::TypeKind::Interface)
                        .then_some(scope.extends.iter())
                        .into_iter()
                        .flatten(),
                )
                .find(|ty| self.invocation_context().same_class(raw_type(ty), q))
        {
            parent.clone()
        } else if let Some(q) = qualifier
            && let Some(owner) = Owner::lookup(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                &Ty::parse(&q),
            )
        {
            owner
                .shape()
                .extends
                .first()
                .cloned()
                .unwrap_or_else(|| "java.lang.Object".into())
        } else {
            scope
                .extends
                .first()
                .cloned()
                .unwrap_or_else(|| "java.lang.Object".into())
        };
        (ty, Nullness::NonNull)
    }

    pub(super) fn cast(&mut self, node: &SyntaxNode) -> (String, Nullness) {
        let target = node
            .children()
            .find(|child| type_node(child) || child.kind() == K::IntersectionType)
            .map_or_else(String::new, |n| name(&n));
        let Some(expr) = node.children().find(expression) else {
            return (target, Nullness::Unspecified);
        };
        let mut inner = expr.clone();
        while inner.kind() == K::ParenExpr {
            let Some(child) = inner.children().find(expression) else {
                break;
            };
            inner = child;
        }
        let (from, nullness) = if matches!(inner.kind(), K::LambdaExpr | K::MethodRefExpr) {
            self.target_expr(&expr, Some(&target))
        } else {
            self.expr(&expr)
        };
        if !from.is_empty() && from != "null" && from != target {
            let shape = jux_augment::class_members(self.db, self.class);
            let method = jux_hir::lower_body_hir(self.db, self.body)
                .method
                .and_then(|i| shape.methods.get(i as usize));
            let generics = || {
                shape
                    .type_params
                    .iter()
                    .chain(method.into_iter().flat_map(|m| &m.type_params))
            };
            if generics().any(|p| param_name(p) == target)
                && !generics().any(|p| {
                    param_name(p) == from
                        && p.split_once(" extends ")
                            .is_some_and(|(_, bound)| bound == target)
                })
            {
                self.report(
                    "type/unchecked-cast",
                    format!("unchecked cast from {from} to {target}"),
                    node,
                    Severity::Warning,
                );
            }
        }
        (target, nullness)
    }

    fn reference_receiver(&mut self, node: &SyntaxNode, receiver: &str) -> (String, bool, bool) {
        let normalized = Ty::parse(receiver).to_string();
        if receiver == "this" {
            return (normalized, true, false);
        }
        if let Some(value) = self.vars.get(receiver) {
            let ty = super::members::read_type(Ty::parse(&value.ty));
            return (ty.to_string(), true, false);
        }
        let Some(expr) = node.children().find(expression) else {
            return (normalized, false, false);
        };
        let is_super = expr.kind() == K::SuperExpr;
        if !is_super
            && matches!(expr.kind(), K::NameExpr | K::FieldAccessExpr)
            && Owner::lookup(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                &Ty::parse(&normalized),
            )
            .is_some()
        {
            return (normalized, false, false);
        }
        let (mut ty, _) = self.expr(&expr);
        if let Some(qualified) = qualified_creation_type(&expr)
            && qualified.contains('.')
            && Owner::lookup(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                &Ty::parse(&qualified),
            )
            .is_some()
        {
            ty = qualified;
        }
        if ty.is_empty() {
            (normalized, false, is_super)
        } else {
            (ty, true, is_super)
        }
    }

    fn reference_owner(
        &self,
        receiver: &str,
        bound: bool,
        constructor: bool,
        first: Option<&Ty>,
    ) -> Option<Owner<'_>> {
        let db = self.db;
        let file = self.body.file(db);
        let cx = self.invocation_context();
        if receiver == "this" {
            Some(Owner::source(db, self.class))
        } else {
            let mut input = Ty::parse(self.vars.get(receiver).map_or(receiver, |v| v.ty.as_str()));
            if !bound
                && !constructor
                && matches!(&input, Ty::Named(_, args) if args.is_empty())
                && let Some(first) = first.map(|ty| super::members::read_type(ty.clone()))
            {
                let base = raw_type(receiver);
                if cx.same_class(base, raw_type(&first.to_string())) {
                    input = first;
                } else if let Some(projected) = cx.project(&first, base) {
                    input = projected;
                }
            }
            Owner::lookup(db, file, Some(self.class), &input)
        }
    }
    fn nonfunctional_reference_target(&self, target: &Ty) -> bool {
        match target {
            Ty::Primitive(_) | Ty::Array(_) | Ty::Void | Ty::Null => true,
            Ty::Named(name, _) if matches!(name.as_str(), "Object" | "java.lang.Object") => true,
            Ty::Named(..) => {
                Owner::lookup(self.db, self.body.file(self.db), Some(self.class), target)
                    .is_some_and(|owner| {
                        Hierarchy::new(self.db, self.body.file(self.db), owner).complete
                    })
            }
            _ => false,
        }
    }

    fn reference_target(&self, target: &Ty) -> Ty {
        let Ty::Named(name, args) = target else {
            return target.clone();
        };
        if !args.is_empty() {
            return target.clone();
        }
        let Some(owner) = Owner::lookup(self.db, self.body.file(self.db), Some(self.class), target)
        else {
            return self
                .method_receiver_bound(name, "")
                .map_or_else(|| target.clone(), |bound| Ty::parse(&bound));
        };
        if owner.shape().type_params.is_empty() {
            return target.clone();
        }
        let args = owner
            .shape()
            .type_params
            .iter()
            .map(|param| {
                let bound = param
                    .split_once(" extends ")
                    .map_or("Object", |(_, bound)| bound);
                Ty::parse(raw_type(bound.split('&').next().unwrap_or(bound)))
            })
            .collect();
        Ty::Named(name.clone(), args)
    }

    pub(super) fn generic_reference_descriptor(&self, target: &Ty) -> Option<(Vec<Ty>, Ty)> {
        let db = self.db;
        let file = self.body.file(db);
        let owner = Owner::lookup(db, file, Some(self.class), target)?;
        if !owner.interface() {
            return None;
        }
        let tree = Hierarchy::new(db, file, owner);
        if !tree.complete {
            return None;
        }
        let (methods, candidates) = tree.methods(db, None, false);
        let mut descriptors = methods.iter().zip(candidates).filter(|(method, _)| {
            let decl = method.declaration;
            !["static", "default", "private"]
                .iter()
                .any(|flag| decl.modifiers.split_whitespace().any(|word| word == *flag))
                && (!method.owner.binary()
                    || decl
                        .modifiers
                        .split_whitespace()
                        .any(|word| word == "abstract"))
                && !matches!(
                    (decl.name.as_str(), decl.params.len()),
                    ("equals", 1) | ("toString" | "hashCode", 0)
                )
        });
        let (method, signature) = descriptors.next()?;
        if descriptors.next().is_some() || method.declaration.type_params.is_empty() {
            return None;
        }
        let params = &method.declaration.type_params;
        let erasures: HashMap<_, _> = params
            .iter()
            .map(|param| {
                let bound = param
                    .split_once(" extends ")
                    .map_or("Object", |(_, bound)| bound);
                (param_name(param).to_owned(), Ty::parse(bound))
            })
            .collect();
        let inputs = signature
            .params
            .iter()
            .map(|param| infer_jls18::substitute(param, &erasures))
            .collect();
        let result = method
            .owner
            .apply(&method.declaration.return_type, Some(method.declaration));
        Some((inputs, result))
    }

    pub(super) fn check_reference(&mut self, node: &SyntaxNode, target: &Ty) {
        let cx = self.invocation_context();
        let descriptor_target = self.reference_target(target);
        let Some((args, result)) = self
            .generic_reference_descriptor(&descriptor_target)
            .or_else(|| cx.functional(&descriptor_target))
        else {
            if self.nonfunctional_reference_target(&descriptor_target) {
                self.report(
                    "type/incompatible-method-reference",
                    "method reference target is not a functional interface",
                    node,
                    Severity::Error,
                );
            }
            return;
        };
        let text = name(node);
        let Some((receiver_text, method)) = text.rsplit_once("::") else {
            return;
        };
        let receiver_text = receiver_text.trim();
        let (receiver, bound, is_super) = self.reference_receiver(node, receiver_text);
        let receiver = receiver.as_str();
        let result = super::members::read_type(result);
        let method = method
            .trim()
            .rsplit_once('>')
            .map_or(method.trim(), |(_, m)| m.trim());
        let witnesses = super::explicit::witnesses(node);
        let reference = Reference {
            receiver,
            receiver_text,
            method,
            args: &args,
            result: &result,
            witnesses: witnesses.as_deref(),
            bound,
            is_super,
        };
        let Some(valid) = self.reference_compatible(node, &reference) else {
            return;
        };
        if !valid {
            self.report(
                "type/incompatible-method-reference",
                format!("method reference {text} is incompatible with {target}"),
                node,
                Severity::Error,
            );
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "local constructor lookup and generic applicability share the declaration"
    )]
    fn local_constructor_reference(
        &self,
        node: &SyntaxNode,
        reference: &Reference<'_>,
    ) -> Option<bool> {
        if reference.method != "new" || reference.bound {
            return None;
        }
        let receiver = Ty::parse(reference.receiver);
        let Ty::Named(class_name, class_args) = &receiver else {
            return None;
        };
        let decl = node
            .ancestors()
            .filter(|n| n.kind() == K::Block)
            .find_map(|block| {
                block
                    .children()
                    .take_while(|n| n.text_range().start() < node.text_range().start())
                    .filter(|n| n.kind() == K::LocalTypeDeclStmt)
                    .flat_map(|n| n.children())
                    .find(|n| {
                        n.kind() == K::ClassDecl
                            && n.child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == class_name)
                    })
            })?;
        if decl
            .children()
            .find(|n| n.kind() == K::Modifiers)
            .is_some_and(|modifiers| modifiers.child_tokens().any(|t| t.text() == "abstract"))
        {
            return Some(false);
        }
        let class_params: Vec<_> = decl
            .children()
            .find(|n| n.kind() == K::TypeParamList)
            .into_iter()
            .flat_map(|n| {
                n.children()
                    .filter(|c| c.kind() == K::TypeParam)
                    .map(|c| name(&c))
                    .collect::<Vec<_>>()
            })
            .collect();
        let bindings: HashMap<_, _> = class_params
            .iter()
            .zip(class_args)
            .map(|(p, a)| (param_name(p).to_owned(), a.clone()))
            .collect();
        let result_ok = *reference.result == Ty::Void
            || self
                .invocation_context()
                .is_assignable(&receiver, reference.result)
            || decl
                .children()
                .filter(|n| matches!(n.kind(), K::ExtendsClause | K::ImplementsClause))
                .flat_map(|n| n.children().filter(type_node).collect::<Vec<_>>())
                .any(|parent| {
                    self.invocation_context().is_assignable(
                        &infer_jls18::substitute(&Ty::parse(&name(&parent)), &bindings),
                        reference.result,
                    )
                });
        if !result_ok {
            return Some(false);
        }
        let body = decl.children().find(|n| n.kind() == K::ClassBody)?;
        let mut constructors = Vec::new();
        for ctor in body.children().filter(|n| n.kind() == K::ConstructorDecl) {
            let params: Vec<_> = ctor
                .children()
                .find(|n| n.kind() == K::ParamList)
                .into_iter()
                .flat_map(|n| {
                    n.children()
                        .filter(|p| p.kind() == K::Param)
                        .collect::<Vec<_>>()
                })
                .collect();
            let varargs = params
                .last()
                .is_some_and(|p| p.child_tokens().any(|t| t.kind() == K::DotDotDot));
            let formal = params
                .iter()
                .map(|param| {
                    let mut ty = param
                        .children()
                        .find(type_node)
                        .map_or_else(String::new, |n| name(&n));
                    for dim in param.children().filter(|n| n.kind() == K::ArrayDim) {
                        ty.push_str(&name(&dim));
                    }
                    if param.child_tokens().any(|t| t.kind() == K::DotDotDot) {
                        ty.push_str("[]");
                    }
                    infer_jls18::substitute(&Ty::parse(&ty), &bindings)
                })
                .collect();
            let type_params = ctor
                .children()
                .find(|n| n.kind() == K::TypeParamList)
                .into_iter()
                .flat_map(|n| {
                    n.children()
                        .filter(|c| c.kind() == K::TypeParam)
                        .map(|c| name(&c))
                        .collect::<Vec<_>>()
                })
                .collect();
            let mut candidate = overload::Candidate {
                params: formal,
                type_params,
                varargs,
            };
            if let Some(witnesses) = reference.witnesses
                && super::explicit::bind(&mut candidate, witnesses, &self.invocation_context())
                    .is_none()
            {
                continue;
            }
            constructors.push(candidate);
        }
        if constructors.is_empty() && !body.children().any(|n| n.kind() == K::ConstructorDecl) {
            constructors.push(overload::Candidate {
                params: Vec::new(),
                type_params: Vec::new(),
                varargs: false,
            });
        }
        let arguments: Vec<_> = reference
            .args
            .iter()
            .cloned()
            .map(overload::Argument::Typed)
            .collect();
        Some(matches!(
            overload::resolve_with(&constructors, &arguments, &self.invocation_context()),
            overload::Resolution::Unique(..)
        ))
    }

    fn anonymous_reference(&self, node: &SyntaxNode, reference: &Reference<'_>) -> bool {
        if reference.receiver_text != "this" || !reference.bound {
            return false;
        }
        let Some(body) = node.ancestors().find(|n| n.kind() == K::ClassBody) else {
            return false;
        };
        if body.parent().is_none_or(|n| n.kind() != K::NewExpr) {
            return false;
        }
        let cx = self.invocation_context();
        let arguments: Vec<_> = reference
            .args
            .iter()
            .cloned()
            .map(super::members::read_type)
            .map(overload::Argument::Typed)
            .collect();
        body.children()
            .filter(|n| n.kind() == K::MethodDecl)
            .any(|method| {
                if !method
                    .child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == reference.method)
                {
                    return false;
                }
                let params: Vec<_> = method
                    .children()
                    .find(|n| n.kind() == K::ParamList)
                    .into_iter()
                    .flat_map(|list| {
                        list.children()
                            .filter(|n| n.kind() == K::Param)
                            .collect::<Vec<_>>()
                    })
                    .collect();
                let varargs = params
                    .last()
                    .is_some_and(|param| param.child_tokens().any(|t| t.kind() == K::DotDotDot));
                let Some(formals) = params
                    .iter()
                    .map(|param| {
                        let mut ty = name(&param.children().find(type_node)?);
                        for dim in param.children().filter(|n| n.kind() == K::ArrayDim) {
                            ty.push_str(&name(&dim));
                        }
                        if param.child_tokens().any(|t| t.kind() == K::DotDotDot) {
                            ty.push_str("[]");
                        }
                        Some(Ty::parse(&ty))
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    return false;
                };
                let type_params = method
                    .children()
                    .find(|n| n.kind() == K::TypeParamList)
                    .into_iter()
                    .flat_map(|list| {
                        list.children()
                            .filter(|n| n.kind() == K::TypeParam)
                            .map(|n| name(&n))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                let candidate = overload::Candidate {
                    params: formals,
                    type_params,
                    varargs,
                };
                let overload::Resolution::Unique(_, bindings) =
                    overload::resolve_with(&[candidate], &arguments, &cx)
                else {
                    return false;
                };
                let result = method
                    .children()
                    .find(type_node)
                    .map_or(Ty::Void, |ty| Ty::parse(&name(&ty)));
                *reference.result == Ty::Void
                    || cx.is_assignable(
                        &infer_jls18::substitute(&result, &bindings),
                        reference.result,
                    )
            })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "method reference lookup and applicability share the resolved hierarchy"
    )]
    fn reference_compatible(
        &mut self,
        node: &SyntaxNode,
        reference: &Reference<'_>,
    ) -> Option<bool> {
        let Reference {
            receiver,
            receiver_text,
            method,
            args,
            result,
            bound,
            ..
        } = *reference;
        let db = self.db;
        let file = self.body.file(db);
        let cx = self.invocation_context();
        let constructor = method == "new";
        if self.anonymous_reference(node, reference) {
            return Some(true);
        }
        if let Some(valid) = self.local_constructor_reference(node, reference) {
            return Some(valid);
        }
        if receiver.ends_with("[]") {
            if constructor {
                return Some(array_constructor(receiver, args, result, &cx));
            }
            if method == "clone" {
                let array = Ty::parse(receiver);
                let valid_args = if bound {
                    args.is_empty()
                } else {
                    args.len() == 1 && cx.is_assignable(&args[0], &array)
                };
                return Some(
                    valid_args && (*result == Ty::Void || cx.is_assignable(&array, result)),
                );
            }
        }
        let receiver_bound = (!constructor)
            .then(|| self.method_receiver_bound(receiver, method))
            .flatten();
        let owner_type = receiver_bound.as_deref().unwrap_or(receiver);
        let mut depth = 0usize;
        let mut bounds = owner_type.split(|ch| match ch {
            '<' => {
                depth += 1;
                false
            }
            '>' => {
                depth = depth.saturating_sub(1);
                false
            }
            '&' if depth == 0 => true,
            _ => false,
        });
        let first_bound = bounds.next().unwrap_or(owner_type).trim();
        let Some(owner) = self.reference_owner(first_bound, bound, constructor, args.first())
        else {
            if file.view(db).config(db).complete {
                self.report(
                    "type/unresolved-method-reference",
                    format!("cannot resolve method reference receiver {receiver_text}"),
                    node,
                    Severity::Error,
                );
            }
            return None;
        };
        if constructor
            && (!matches!(
                owner.shape().kind,
                jux_stub::TypeKind::Class | jux_stub::TypeKind::Record
            ) || owner
                .shape()
                .modifiers
                .split_whitespace()
                .any(|modifier| modifier == "abstract"))
        {
            return Some(false);
        }
        let mut tree = if constructor {
            Hierarchy::single(owner)
        } else {
            Hierarchy::new(db, file, owner)
        };
        for bound_type in bounds {
            let Some(owner) = self.reference_owner(bound_type.trim(), bound, false, args.first())
            else {
                tree.complete = false;
                continue;
            };
            let extra = Hierarchy::new(db, file, owner);
            tree.complete &= extra.complete;
            for owner in extra.owners {
                if tree.owners.iter().all(|existing| !existing.same(&owner)) {
                    tree.owners.push(owner);
                }
            }
        }
        if !constructor
            && !tree.has_method(method)
            && let Some(object) =
                Owner::lookup(db, file, Some(self.class), &Ty::parse("java.lang.Object"))
            && object.shape().methods.iter().any(|decl| {
                decl.name == method
                    && decl
                        .modifiers
                        .split_whitespace()
                        .any(|flag| flag == "public")
            })
            && tree.owners.iter().all(|existing| !existing.same(&object))
        {
            tree.owners.push(object);
        }
        if !tree.complete {
            return None;
        }
        let (methods, candidates) = tree.methods(db, (!constructor).then_some(method), constructor);
        if methods.iter().zip(&candidates).any(|(method, candidate)| {
            let declaration = method.declaration;
            (method
                .owner
                .is_binary_named("java.lang.invoke.MethodHandle")
                || method.owner.is_binary_named("java.lang.invoke.VarHandle"))
                && declaration
                    .modifiers
                    .split_whitespace()
                    .any(|flag| flag == "native")
                && candidate.varargs
                && candidate.params.as_slice() == [Ty::parse("java.lang.Object[]")]
                && method.owner.accessible(
                    db,
                    self.class,
                    &declaration.modifiers,
                    tree.owners[0].class(),
                )
                && (bound
                    || args
                        .first()
                        .is_some_and(|first| cx.is_assignable(first, &Ty::parse(receiver))))
                && (*result == Ty::Void || Ty::parse(&declaration.return_type) != Ty::Void)
        }) {
            return Some(true);
        }
        if constructor && methods.is_empty() {
            return Some(
                args.is_empty()
                    && tree.owners[0].shape().components.is_empty()
                    && (*result == Ty::Void || cx.is_assignable(&Ty::parse(receiver), result)),
            );
        }
        Some(self.resolve_reference_candidates(
            &tree,
            &methods,
            candidates,
            reference,
            receiver_bound.is_some(),
        ))
    }

    fn resolve_reference_candidates(
        &self,
        tree: &Hierarchy<'_>,
        methods: &[super::members::Method<'_>],
        candidates: Vec<overload::Candidate>,
        reference: &Reference<'_>,
        type_variable: bool,
    ) -> bool {
        let db = self.db;
        let file = self.body.file(db);
        let cx = self.invocation_context();
        let Reference {
            receiver,
            args,
            result,
            ..
        } = *reference;
        let (direct, unbound) =
            self.reference_candidates(tree, methods, candidates, reference, type_variable);
        let shape = jux_augment::class_members(db, self.class);
        let hir = jux_hir::lower_body_hir(db, self.body);
        let mut lexical: Vec<_> = shape
            .type_params
            .iter()
            .chain(
                hir.method
                    .and_then(|i| shape.methods.get(i as usize))
                    .into_iter()
                    .flat_map(|m| &m.type_params),
            )
            .map(|param| param_name(param))
            .collect();
        let declarations = jux_db::file_decl_shape(db, file);
        let mut parent = declarations.types[self.class.index(db) as usize].parent;
        while let Some(index) = parent {
            let enclosing = &declarations.types[index as usize];
            lexical.extend(enclosing.type_params.iter().map(|param| param_name(param)));
            parent = enclosing.parent;
        }
        let direct_result =
            reference_search(receiver, methods, &direct, args, result, &lexical, &cx);
        let unbound_result = args.split_first().and_then(|(first, tail)| {
            if cx.is_assignable(first, &Ty::parse(receiver)) {
                reference_search(receiver, methods, &unbound, tail, result, &lexical, &cx)
            } else {
                None
            }
        });
        match (direct_result, unbound_result) {
            (Some(valid), None) | (None, Some(valid)) => valid,
            _ => false,
        }
    }

    fn reference_candidates(
        &self,
        tree: &Hierarchy<'_>,
        methods: &[super::members::Method<'_>],
        candidates: Vec<overload::Candidate>,
        reference: &Reference<'_>,
        type_variable: bool,
    ) -> (ReferenceCandidates, ReferenceCandidates) {
        let constructor = reference.method == "new";
        let mut direct = Vec::new();
        let mut unbound = Vec::new();
        let cx = self.invocation_context();
        for (index, (method, mut candidate)) in methods.iter().zip(candidates).enumerate() {
            let witnesses = if let Some(args) = reference.witnesses {
                let Some(bindings) = super::explicit::bind(&mut candidate, args, &cx) else {
                    continue;
                };
                bindings
            } else {
                HashMap::new()
            };
            if constructor {
                candidate
                    .type_params
                    .extend(method.owner.shape().type_params.iter().cloned());
            }
            let decl = method.declaration;
            if !method.owner.accessible(
                self.db,
                self.class,
                &decl.modifiers,
                tree.owners[0].class(),
            ) {
                continue;
            }
            let is_static = decl.modifiers.split_whitespace().any(|w| w == "static");
            if (is_static && !reference.bound && reference.receiver.contains('<'))
                || (reference.is_super
                    && decl.modifiers.split_whitespace().any(|w| w == "abstract"))
                || (type_variable && decl.modifiers.split_whitespace().any(|w| w == "private"))
                || (type_variable
                    && method.owner.is_binary_named("java.lang.Object")
                    && decl.modifiers.split_whitespace().any(|w| w == "protected")
                    && jux_db::file_decl_shape(self.db, self.body.file(self.db))
                        .package
                        .as_deref()
                        != Some("java.lang"))
            {
                continue;
            }
            let candidate = ReferenceCandidate {
                index,
                signature: candidate,
                witnesses,
            };
            if constructor || (reference.bound && !is_static) || (!reference.bound && is_static) {
                direct.push(candidate);
            } else if !reference.bound && !is_static {
                unbound.push(candidate);
            }
        }
        (direct, unbound)
    }

    pub(super) fn creation_context(&mut self, node: &SyntaxNode) {
        let enclosing = node.children().find(expression).map(|e| self.expr(&e).0);
        if enclosing
            .as_deref()
            .is_some_and(|ty| ty == "null" || ty.ends_with("[]") || super::primitive(ty))
        {
            self.report(
                "type/invalid-enclosing-instance",
                "qualified class creation requires an enclosing instance",
                node,
                Severity::Error,
            );
        }
        let Some(body) = node.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        if enclosing.is_some_and(|ty| ty.contains('&')) {
            self.report(
                "type/non-denotable-enclosing-type",
                "anonymous class requires a denotable enclosing type",
                node,
                Severity::Error,
            );
        }
        for member in body.children() {
            if let Some(block) = member.children().find(|n| n.kind() == K::Block) {
                let saved = self.vars.clone();
                if let Some(list) = member.children().find(|n| n.kind() == K::ParamList) {
                    for p in list.children().filter(|n| n.kind() == K::Param) {
                        let Some(id) = p.child_tokens().find(|t| t.kind() == K::Ident) else {
                            continue;
                        };
                        let Some(ty) = p.children().find(type_node) else {
                            continue;
                        };
                        let mut ty = name(&ty);
                        if p.child_tokens().any(|t| t.kind() == K::DotDotDot) {
                            ty.push_str("[]");
                        }
                        self.vars.insert(
                            id.text().into(),
                            super::Value {
                                ty,
                                nullness: Nullness::Unspecified,
                                definitely_null: false,
                                explicit_nullable: false,
                                assigned: true,
                                resource: false,
                                closed: false,
                                escaped: false,
                                present: false,
                                range: p.text_range(),
                            },
                        );
                    }
                }
                let result = member
                    .children()
                    .find(type_node)
                    .map_or_else(String::new, |t| name(&t));
                let prior = std::mem::replace(&mut self.return_type, result);
                self.statement(&block);
                self.return_type = prior;
                self.vars = saved;
            }
        }
    }
}

//! Resolve calls and constructor invocations against the receiver's member set.

use super::members::{Hierarchy, Method, Owner, read_type};
use super::{
    CallSite, Checker, Nullness, annotation_nullness, definite_mismatch, expression, name,
    null_marked, raw_type, type_context, type_node,
};
use crate::{infer_jls18, overload, ty::Ty};
use jux_db::file_decl_shape;
use jux_diagnostics::Severity;
use jux_hir::Symbol;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use std::collections::HashMap;

type ResultType = (String, Nullness);
fn local_declaration(expr: &SyntaxNode, ty: &str) -> Option<SyntaxNode> {
    expr.ancestors()
        .filter(|n| n.kind() == K::Block)
        .find_map(|block| {
            block
                .children()
                .take_while(|n| n.text_range().start() < expr.text_range().start())
                .filter(|n| n.kind() == K::LocalTypeDeclStmt)
                .flat_map(|n| n.children())
                .find(|n| {
                    n.child_tokens()
                        .find(|t| t.kind() == K::Ident)
                        .is_some_and(|t| t.text() == ty)
                })
        })
}
fn local_supertype(expr: &SyntaxNode, ty: &str) -> Option<Ty> {
    let parents: Vec<_> = local_declaration(expr, ty)?
        .children()
        .filter(|n| matches!(n.kind(), K::ExtendsClause | K::ImplementsClause))
        .flat_map(|c| c.children())
        .filter(type_node)
        .map(|n| name(&n))
        .collect();
    (!parents.is_empty()).then(|| Ty::parse(&parents.join("&")))
}
// A method-local type has lexical scope but no file-level ClassId.
fn local_method(expr: &SyntaxNode, ty: &Ty, selector: Option<&str>) -> Option<(Vec<Ty>, Ty)> {
    let Ty::Named(name, args) = ty else {
        return None;
    };
    let node = local_declaration(expr, name)?;
    if selector.is_none() && node.kind() != K::InterfaceDecl {
        return None;
    }
    let (shape, _, _) = jux_stub::extract(&node.parent()?, &node.to_full_string());
    let decl = shape.types.first()?;
    let mut methods = decl.methods.iter().filter(|m| {
        !m.constructor
            && selector.map_or_else(
                || {
                    !m.modifiers
                        .split_whitespace()
                        .any(|word| matches!(word, "default" | "private" | "static"))
                },
                |s| s == m.name,
            )
    });
    let method = methods.next()?;
    if methods.next().is_some() {
        return None;
    }
    let bindings = decl
        .type_params
        .iter()
        .zip(args)
        .map(|(p, arg)| {
            let val = match arg {
                Ty::Wildcard(None) => {
                    Ty::parse(p.split_once(" extends ").map_or("Object", |(_, b)| b))
                }
                _ => read_type(arg.clone()),
            };
            (super::members::param_name(p).to_owned(), val)
        })
        .collect();
    let apply = |text: &str| infer_jls18::substitute(&Ty::parse(text), &bindings);
    Some((
        method.params.iter().map(|p| apply(&p.ty)).collect(),
        apply(&method.return_type),
    ))
}

pub(super) fn local_descriptor(expr: &SyntaxNode, target: &Ty) -> Option<(Vec<Ty>, Ty)> {
    local_method(expr, target, None)
}

fn anonymous_method_result(site: &CallSite<'_>) -> Option<ResultType> {
    let body = site.node.ancestors().find(|n| n.kind() == K::ClassBody)?;
    if body.parent()?.kind() != K::NewExpr {
        return None;
    }
    let method = body.children().find(|n| {
        n.kind() == K::MethodDecl
            && n.child_tokens()
                .any(|t| t.kind() == K::Ident && t.text() == site.method_name)
            && n.descendants().filter(|n| n.kind() == K::Param).count() == site.args.len()
    })?;
    Some((
        method
            .children()
            .find(type_node)
            .map_or_else(|| "void".to_owned(), |n| name(&n)),
        Nullness::Unspecified,
    ))
}
fn unknown() -> ResultType {
    (String::new(), Nullness::Unspecified)
}

impl<'db> Checker<'db> {
    pub(super) fn invoke(
        &mut self,
        site: &CallSite<'_>,
        receiver: Option<&SyntaxNode>,
    ) -> ResultType {
        let db = self.db;
        let file = self.body.file(db);
        if receiver.is_none()
            && let Some(result) = anonymous_method_result(site)
        {
            return result;
        }
        if self.has_local_types
            && receiver.is_some()
            && let Some((params, ret)) = local_method(
                site.node,
                &Ty::parse(site.receiver_ty),
                Some(site.method_name),
            )
            && params.len() == site.args.len()
        {
            return (ret.to_string(), Nullness::Unspecified);
        }
        if site.method_name == "getClass" && site.args.is_empty() {
            let ty = if site.receiver_ty.is_empty() {
                jux_augment::class_members(db, self.class).name.as_str()
            } else {
                site.receiver_ty
            };
            return (
                format!(
                    "Class<? extends {}{}>",
                    raw_type(ty),
                    "[]".repeat(ty.matches("[]").count())
                ),
                Nullness::NonNull,
            );
        }
        if site.receiver_ty.ends_with("[]") && site.method_name == "clone" && site.args.is_empty() {
            return (site.receiver_ty.into(), Nullness::NonNull);
        }
        let owner = if receiver.is_none() {
            Owner::source(db, self.class)
        } else {
            let Some(owner) = Owner::lookup(
                db,
                file,
                Some(self.class),
                &read_type(Ty::parse(site.receiver_ty)),
            ) else {
                return unknown();
            };
            owner
        };
        if owner.is_binary_named("java.util.Objects")
            && site.method_name == "requireNonNull"
            && let Some(arg) = site.args.first()
            && !matches!(site.actual[0], Ty::Error)
        {
            if arg.kind() == K::NameExpr
                && let Some(var) = self.vars.get_mut(&name(arg))
            {
                var.nullness = Nullness::NonNull;
                var.definitely_null = false;
            }
            return (site.actual[0].to_string(), Nullness::NonNull);
        }
        let mut tree = Hierarchy::new(db, file, owner);
        if let Some(parent) = tree.missing_parent(db, file) {
            self.report(
                "semantic/class-completion-failed",
                format!("cannot access inherited members: class file for {parent} not found"),
                site.node,
                Severity::Error,
            );
            return unknown();
        }
        if receiver.is_none() && !tree.has_method(site.method_name) {
            self.lexical_methods(site, &mut tree);
        }
        if receiver.is_some() && !tree.has_method(site.method_name) {
            add_object_method(db, file, self.class, site.method_name, &mut tree);
        }
        let kind = if receiver.is_some_and(|r| r.kind() == K::SuperExpr) {
            Invocation::Super
        } else {
            Invocation::Method
        };
        self.select(site, &tree, kind)
    }

    fn lexical_methods(&self, site: &CallSite<'_>, tree: &mut Hierarchy<'db>) {
        let db = self.db;
        let file = self.body.file(db);
        let shape = file_decl_shape(db, file);
        let mut lexical = self.class;
        while let Some(index) = shape.types[lexical.index(db) as usize].parent {
            lexical = jux_hir::ClassId::new(db, file, index);
            let parent = Hierarchy::new(db, file, Owner::source(db, lexical));
            if parent.has_method(site.method_name) {
                *tree = parent;
                break;
            }
        }
        if !tree.has_method(site.method_name) {
            for wildcard in [false, true] {
                let mut imports = Vec::new();
                for import in shape
                    .imports
                    .iter()
                    .filter(|i| i.is_static && i.wildcard == wildcard)
                {
                    let path = if wildcard {
                        &import.path
                    } else if let Some((path, member)) = import.path.rsplit_once('.')
                        && member == site.method_name
                    {
                        path
                    } else {
                        continue;
                    };
                    if let Some(owner) = Owner::lookup(db, file, None, &Ty::parse(path)) {
                        let parent = Hierarchy::new(db, file, owner);
                        if parent.has_method(site.method_name) {
                            imports.extend(parent.owners);
                        }
                    }
                }
                if !imports.is_empty() {
                    tree.owners = imports;
                    break;
                }
            }
        }
    }
    pub(super) fn construct(&mut self, node: &SyntaxNode, target: Option<&str>) -> ResultType {
        self.creation_context(node);
        let ty = node
            .children()
            .find(type_node)
            .map_or_else(String::new, |c| name(&c));
        let args: Vec<_> = node
            .children()
            .find(|n| n.kind() == K::ArgList)
            .map_or_else(Vec::new, |a| a.children().filter(expression).collect());
        let db = self.db;
        let file = self.body.file(db);
        if self.has_local_types && local_declaration(node, raw_type(&ty)).is_some() {
            self.argument_types(&args);
            return (ty, Nullness::NonNull);
        }
        let diamond = ty.ends_with("<>");
        let expected = target;
        // JLS 7 §15.12.2.7: argument constraints precede assignment context.
        let target = target.filter(|_| args.is_empty() || !self.pre_java8());
        let target = target.filter(|target| {
            diamond
                && raw_type(target).rsplit('.').next() == raw_type(&ty).rsplit('.').next()
                && target.contains('<')
                && !target.contains('?')
        });
        let Some(owner) = Owner::lookup(
            db,
            file,
            Some(self.class),
            &Ty::parse(target.unwrap_or(&ty)),
        ) else {
            self.argument_types(&args);
            return (ty, Nullness::NonNull);
        };
        let actual = self.constructor_arguments(&owner, &args, diamond && target.is_none());
        if ["WeakReference", "SoftReference", "PhantomReference"]
            .iter()
            .any(|class| raw_type(&ty).ends_with(class))
            && let Some(arg) = args.first()
            && self.value_class(&actual[0].to_string())
        {
            self.report(
                "valhalla/identity-sensitive-value-class",
                "identity-sensitive reference to a value class",
                arg,
                Severity::Error,
            );
        }

        let declaration = owner.shape();
        let mut constructed = target.unwrap_or(&ty).to_owned();
        if declaration.methods.iter().any(|m| m.constructor) {
            let site = CallSite {
                node,
                target: expected,
                args: &args,
                actual: &actual,
                method_name: raw_type(ty.rsplit(">.").next().unwrap_or(&ty)),
                receiver_ty: &ty,
                discarded: false,
            };
            let (inferred, _) = self.select(
                &site,
                &Hierarchy::single(owner),
                Invocation::Constructor {
                    diamond: diamond && target.is_none(),
                },
            );
            if !inferred.is_empty() {
                constructed = inferred;
            }
        } else if !args.is_empty()
            && !owner.binary()
            && declaration.kind == jux_stub::TypeKind::Class
            && !file.view(db).config(db).lombok
            && declaration.annotations.is_empty()
        {
            self.report(
                "type/no-applicable-constructor",
                format!("{} has only a default constructor", declaration.name),
                node,
                Severity::Error,
            );
        }
        (constructed, Nullness::NonNull)
    }

    fn constructor_arguments(
        &mut self,
        owner: &Owner<'_>,
        args: &[SyntaxNode],
        infer: bool,
    ) -> Vec<Ty> {
        let mut constructors = owner
            .shape()
            .methods
            .iter()
            .filter(|m| m.constructor && m.params.len() == args.len());
        if !infer
            && let Some(ctor) = constructors.next()
            && constructors.next().is_none()
            && ctor.type_params.is_empty()
        {
            return args
                .iter()
                .zip(&ctor.params)
                .map(|(a, p)| {
                    let target = owner.apply(&p.ty, Some(ctor));
                    self.argument(a, Some(&target.to_string()))
                })
                .collect();
        }
        self.argument_types(args)
    }
    pub(super) fn argument_types(&mut self, args: &[SyntaxNode]) -> Vec<Ty> {
        args.iter().map(|arg| self.argument(arg, None)).collect()
    }
    fn argument(&mut self, arg: &SyntaxNode, target: Option<&str>) -> Ty {
        let (ty, _) = if matches!(arg.kind(), K::NewExpr | K::CallExpr | K::TernaryExpr) {
            self.target_expr(arg, target)
        } else {
            self.expr(arg)
        };
        if arg.kind() == K::NameExpr
            && let Some(value) = self.vars.get_mut(&name(arg))
        {
            value.escaped = true;
            // A local class has no global ClassId. Its declared superclass
            // still contributes parameterized supertypes to invocation inference.
            if self.has_local_types
                && !ty.contains(['.', '<', '['])
                && let Some(parent) = local_supertype(arg, &ty)
            {
                return parent;
            }
        }
        if self.has_local_types
            && arg.kind() == K::NewExpr
            && let Some(parent) = local_supertype(arg, &ty)
        {
            return parent;
        }
        if arg.kind() == K::NameExpr
            && !ty.contains(['.', '[', '<'])
            && ty.chars().next().is_some_and(char::is_uppercase)
            && let Some(parent) = arg
                .ancestors()
                .find(|n| n.kind() == K::ClassBody)
                .and_then(|body| body.parent())
                .filter(|n| n.kind() == K::NewExpr)
                .and_then(|n| n.children().find(type_node))
            && let Some((fqn, _)) = super::binary_type(
                self.db,
                self.body.file(self.db),
                &format!("{}.{ty}", raw_type(&name(&parent))),
            )
        {
            return Ty::parse(&fqn);
        }
        // A standalone value cannot be a wildcard: in a substituted T[]
        // the trailing dimensions belong to the captured component.
        if ty.starts_with('?')
            && let Some(element) = ty.strip_suffix("[]")
        {
            return Ty::Array(Box::new(Ty::parse(element)));
        }
        Ty::parse(&ty)
    }

    fn poly_arguments(&mut self, site: &CallSite<'_>, overloaded: bool) -> Vec<overload::Argument> {
        let mut arguments = site.arguments();
        for (arg, argument) in site.args.iter().zip(&mut arguments) {
            let mut arg = arg.clone();
            while arg.kind() == K::ParenExpr {
                let Some(inner) = arg.children().find(expression) else {
                    break;
                };
                arg = inner;
            }
            if arg.kind() == K::LambdaExpr && !matches!(argument, overload::Argument::Lambda { .. })
            {
                *argument = overload::Argument::Lambda {
                    arity: super::lambda_arity(&arg),
                    returns_value: true,
                };
            } else if arg.kind() == K::MethodRefExpr {
                *argument = overload::Argument::MethodReference;
            }
            if let overload::Argument::Lambda { arity, .. } = argument
                && let Some(body) = arg
                    .children()
                    .find(|n| expression(n) || n.kind() == K::Block)
            {
                let (void_compatible, value_compatible) = super::poly::lambda_shape(&body);
                let explicitly_typed = *arity == 0
                    || arg
                        .children()
                        .find(|n| n.kind() == K::LambdaParamList)
                        .is_some_and(|params| {
                            params
                                .children()
                                .filter(|n| n.kind() == K::LambdaParam)
                                .all(|param| {
                                    param
                                        .children()
                                        .any(|n| super::type_node(&n) && n.kind() != K::VarType)
                                })
                        });
                let result_hint = if overloaded && body.kind() == K::LiteralExpr {
                    let ty = super::literal(&body).0;
                    (!ty.is_empty() && ty != "null").then(|| Ty::parse(&ty))
                } else {
                    None
                };
                let hint = if overloaded && *arity == 0 && body.kind() == K::CallExpr {
                    let saved = self.vars.clone();
                    let ty = self.expr(&body).0;
                    self.vars = saved;
                    (!ty.is_empty()).then(|| Ty::parse(&ty))
                } else {
                    None
                };
                *argument = overload::Argument::ShapedLambda {
                    arity: *arity,
                    void_compatible,
                    value_compatible,
                    explicitly_typed,
                    hint,
                    result_hint,
                };
            } else if overloaded
                && *argument == overload::Argument::MethodReference
                && let Some(reference) = self.exact_poly_reference(&arg)
            {
                *argument = reference;
            }
        }
        arguments
    }
    fn exact_poly_reference(&self, arg: &SyntaxNode) -> Option<overload::Argument> {
        let text = name(arg);
        let (receiver, selector) = text.split_once("::")?;
        let receiver_node = arg.children().find(expression);
        let variable = self.vars.get(receiver);
        let bound = variable.is_some()
            || receiver_node
                .as_ref()
                .is_some_and(|n| n.kind() == K::LiteralExpr);
        let receiver_ty = if let Some(variable) = variable {
            Ty::parse(&variable.ty)
        } else if let Some(node) = receiver_node.filter(|n| n.kind() == K::LiteralExpr) {
            Ty::parse(&super::literal(&node).0)
        } else {
            Ty::parse(receiver)
        };
        if selector == "clone" && matches!(receiver_ty, Ty::Array(_)) {
            return Some(overload::Argument::ExactMethodReference {
                params: if bound {
                    Vec::new()
                } else {
                    vec![receiver_ty.clone()]
                },
                result: receiver_ty,
            });
        }
        let owner = Owner::lookup(
            self.db,
            self.body.file(self.db),
            Some(self.class),
            &receiver_ty,
        )?;
        let tree = Hierarchy::new(self.db, self.body.file(self.db), owner);
        let (methods, candidates) = tree.methods(self.db, Some(selector), false);
        let ([method], [candidate]) = (methods.as_slice(), candidates.as_slice()) else {
            return None;
        };
        if !candidate.type_params.is_empty() || candidate.varargs {
            return None;
        }
        let mut params = candidate.params.clone();
        if !bound
            && !method
                .declaration
                .modifiers
                .split_whitespace()
                .any(|s| s == "static")
        {
            params.insert(0, receiver_ty);
        }
        Some(overload::Argument::ExactMethodReference {
            params,
            result: method
                .owner
                .apply(&method.declaration.return_type, Some(method.declaration)),
        })
    }
    // A conditional whose arm is a poly invocation cannot be classified
    // as numeric using the standalone instantiation of that invocation.
    fn generic_result_expression(&self, expr: &SyntaxNode) -> bool {
        expr.kind() == K::CallExpr
            && self
                .result
                .resolved_calls
                .iter()
                .rev()
                .find(|(range, _)| *range == expr.text_range())
                .is_some_and(|(_, id)| {
                    jux_augment::class_members(self.db, id.class(self.db))
                        .methods
                        .get(id.index(self.db) as usize)
                        .is_some_and(|decl| {
                            decl.type_params
                                .iter()
                                .any(|p| super::members::param_name(p) == decl.return_type)
                        })
                })
    }
    fn applicability_arguments(
        &mut self,
        site: &CallSite<'_>,
        overloaded: bool,
    ) -> Vec<overload::Argument> {
        let mut arguments = self.poly_arguments(site, overloaded);
        if overloaded {
            for (arg, input) in site.args.iter().zip(&mut arguments) {
                if arg.kind() == K::TernaryExpr
                    && arg
                        .children()
                        .filter(expression)
                        .skip(1)
                        .any(|branch| self.generic_result_expression(&branch))
                {
                    *input = overload::Argument::Typed(Ty::Error);
                }
            }
        }
        arguments
    }
    pub(super) fn select(
        &mut self,
        site: &CallSite<'_>,
        tree: &Hierarchy<'_>,
        kind: Invocation,
    ) -> ResultType {
        let file = self.body.file(self.db);
        let root = &tree.owners[0];
        let constructor = matches!(kind, Invocation::Constructor { .. });
        let selector = (!constructor).then_some(site.method_name);
        let (methods, mut candidates) = tree.methods(self.db, selector, constructor);
        let node = site.node;
        if methods.is_empty() {
            return self.missing_method(tree, site, constructor);
        }
        qualify_member_params(self.db, file, site, &methods, &mut candidates);
        prepare_candidates(root, site, kind, &methods, &mut candidates);
        let arguments = self.applicability_arguments(site, candidates.len() > 1);
        let cx = self.invocation_context();
        let receiver = if kind == Invocation::Super {
            None
        } else {
            root.class()
        };
        let accessible = |m: &Method<'_>| {
            (constructor && protected_construction(node, m))
                || (kind == Invocation::Super
                    && m.declaration
                        .modifiers
                        .split_whitespace()
                        .any(|s| s == "protected"))
                || m.owner
                    .accessible(self.db, self.class, &m.declaration.modifiers, receiver)
        };
        let mut indices = Vec::new();
        let mut visible = Vec::new();
        let explicit = super::explicit::witnesses(node);
        let mut bindings_by_index = Vec::new();
        for (i, (method, mut candidate)) in methods.iter().zip(candidates).enumerate() {
            if accessible(method) {
                if let Some(args) = &explicit {
                    let Some(bindings) = super::explicit::bind(&mut candidate, args, &cx) else {
                        continue;
                    };
                    bindings_by_index.push(bindings);
                }
                indices.push(i);
                visible.push(candidate);
            }
        }
        if visible.is_empty() {
            return self.no_visible_method(site, explicit.is_some());
        }
        let (resolution, deferred) = resolve_invocation(site, &visible, &arguments, &cx);
        match resolution {
            overload::Resolution::Unique(index, mut bindings) => {
                if explicit.is_some() {
                    bindings = bindings_by_index.swap_remove(index);
                }
                return self.finish_selection(
                    site,
                    &methods[indices[index]],
                    &visible[index],
                    bindings,
                    kind,
                    deferred,
                );
            }
            _ if site.actual.iter().zip(site.args).any(|(a, n)| {
                *a == Ty::Error && !matches!(n.kind(), K::LambdaExpr | K::MethodRefExpr)
            }) => {}
            overload::Resolution::Ambiguous => self.report(
                "type/ambiguous-call",
                format!("ambiguous invocation of {}", site.method_name),
                node,
                Severity::Error,
            ),
            overload::Resolution::None
                if explicit.is_some()
                    || (file.view(self.db).config(self.db).complete && tree.complete)
                    || proven_generic_mismatch(tree, &visible, site)
                    || definite_mismatch(&visible, site.actual) =>
            {
                let code = if constructor {
                    "type/no-applicable-constructor"
                } else {
                    "type/no-applicable-overload"
                };
                let args = site
                    .actual
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                self.report(
                    code,
                    format!("no applicable overload of {}({args})", site.method_name),
                    node,
                    Severity::Error,
                );
            }
            overload::Resolution::None => {}
        }
        unknown()
    }

    // Unlike an explicit supertype, var retains the anonymous class's members.
    fn anonymous_local_method(&self, site: &CallSite<'_>) -> Option<ResultType> {
        let receiver = site
            .node
            .children()
            .find(expression)?
            .children()
            .find(expression)?;
        if receiver.kind() != K::NameExpr {
            return None;
        }
        let local = self.vars.get(&name(&receiver))?;
        let declaration = receiver
            .ancestors()
            .filter(|n| n.kind() == K::Block)
            .flat_map(|n| n.children())
            .find(|n| {
                n.kind() == K::LocalVarDeclStmt && n.text_range().contains_range(local.range)
            })?;
        declaration.children().find(|n| n.kind() == K::VarType)?;
        let init = declaration
            .children()
            .find(|n| n.kind() == K::VarDeclarator && n.text_range().contains_range(local.range))?
            .children()
            .find(|n| n.kind() == K::NewExpr)?;
        let body = init.children().find(|n| n.kind() == K::ClassBody)?;
        let method = body.children().find(|n| {
            n.kind() == K::MethodDecl
                && n.child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == site.method_name)
                && n.descendants().filter(|c| c.kind() == K::Param).count() == site.args.len()
        })?;
        Some((
            method
                .children()
                .find(type_node)
                .map_or_else(|| "void".to_owned(), |n| name(&n)),
            Nullness::Unspecified,
        ))
    }
    fn missing_method(
        &mut self,
        tree: &Hierarchy<'_>,
        site: &CallSite<'_>,
        constructor: bool,
    ) -> ResultType {
        let root = &tree.owners[0];
        let file = self.body.file(self.db);
        let node = site.node;
        let anonymous = node
            .children()
            .find(expression)
            .and_then(|n| n.children().find(expression))
            .is_some_and(|r| {
                let mut receiver = r;
                while receiver.kind() == K::ParenExpr {
                    let Some(inner) = receiver.children().find(expression) else {
                        return false;
                    };
                    receiver = inner;
                }
                receiver.kind() == K::NewExpr
                    && receiver.children().any(|n| n.kind() == K::ClassBody)
            });
        if let Some(result) = self.anonymous_local_method(site) {
            return result;
        }
        let concrete_source = !anonymous
            && root.class().is_some()
            && !file.view(self.db).config(self.db).lombok
            && root.shape().annotations.is_empty()
            && (root.shape().type_params.is_empty() || !site.receiver_ty.is_empty())
            && (!site.receiver_ty.is_empty()
                || (file.view(self.db).config(self.db).complete
                    && !file_decl_shape(self.db, file)
                        .imports
                        .iter()
                        .any(|i| i.is_static)
                    && !node.ancestors().any(|n| n.kind() == K::ClassBody)))
            && (!object_method_name(site.method_name)
                || (matches!(site.method_name, "clone" | "finalize") && root.interface()));
        if !constructor && tree.complete && (concrete_source || (!anonymous && root.binary())) {
            let selector = node
                .child_tokens()
                .find(|token| token.kind() == K::Ident)
                .or_else(|| {
                    node.children()
                        .find(expression)?
                        .child_tokens()
                        .filter(|token| token.kind() == K::Ident)
                        .last()
                });
            self.report_range(
                "type/unresolved-method",
                format!(
                    "method {} is not available on {}",
                    site.method_name, site.receiver_ty
                ),
                selector.map_or_else(|| node.text_range(), |t| t.text_range()),
                Severity::Error,
            );
        }
        unknown()
    }
    fn no_visible_method(&mut self, site: &CallSite<'_>, explicit: bool) -> ResultType {
        let node = site.node;
        if explicit {
            self.report(
                "type/invalid-type-arguments",
                "no applicable overload for the explicit type arguments",
                node,
                Severity::Error,
            );
            return unknown();
        }
        {
            self.report(
                "type/inaccessible-method",
                format!("{} is not accessible here", site.method_name),
                node,
                Severity::Error,
            );
            unknown()
        }
    }

    fn finish_selection(
        &mut self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        candidate: &overload::Candidate,
        bindings: HashMap<String, Ty>,
        kind: Invocation,
        deferred: bool,
    ) -> ResultType {
        if self.pre_java8()
            && method.owner.interface()
            && method
                .declaration
                .modifiers
                .split_whitespace()
                .any(|m| m == "static")
        {
            self.report(
                "semantic/unsupported-feature",
                "static interface method invocation requires Java 8 or later",
                site.node,
                Severity::Error,
            );
        }
        let mut bindings = self.instantiate(site, method, candidate, bindings);
        self.nested_equalities(site, candidate, &mut bindings);

        let actual = self.reattribute_arguments(site, candidate, &bindings);
        let attributed = CallSite {
            actual: &actual,
            ..*site
        };
        if deferred
            && !actual.contains(&Ty::Error)
            && overload::resolve_with(
                std::slice::from_ref(candidate),
                &self.poly_arguments(&attributed, false),
                &self.invocation_context(),
            ) == overload::Resolution::None
            && !self.captured_argument_satisfies(&attributed, candidate)
        {
            let code = if matches!(kind, Invocation::Constructor { .. }) {
                "type/no-applicable-constructor"
            } else {
                "type/no-applicable-overload"
            };
            self.report(
                code,
                format!("no applicable overload of {}", site.method_name),
                site.node,
                Severity::Error,
            );
            return unknown();
        }
        self.record_selection(&attributed, method, candidate, &bindings);
        self.infer_lambda_results(&attributed, candidate, &mut bindings);
        let result = self.invocation_result(&attributed, method, &bindings, kind);

        // javac inserts a checkcast at the consumer of an erased generic
        // result. The cast type, not just the selected method, must be accessible.
        if let Some(target) = site.target
            && target == result.0
            && method
                .owner
                .shape()
                .type_params
                .iter()
                .chain(&method.declaration.type_params)
                .any(|p| super::members::param_name(p) == method.declaration.return_type)
            && let Some((owner, member)) = raw_type(target).rsplit_once('.')
            && let Some(outer) =
                super::scoped_class(self.db, self.body.file(self.db), Some(self.class), owner)
            && let Some(id) = jux_hir::resolve_in_class(self.db, outer, member)
            && super::nest_host(self.db, id) != super::nest_host(self.db, self.class)
            && jux_augment::class_members(self.db, id)
                .modifiers
                .split_whitespace()
                .any(|m| m == "private")
        {
            self.report(
                "type/inaccessible-type",
                format!("conversion requires access to private type {target}"),
                site.node,
                Severity::Error,
            );
        }
        result
    }

    // For an argument such as identity() returning F<X,X>, the two
    // corresponding parameters of its target must denote the same type.
    // Incorporate that equality before target-typing the other arguments.
    fn nested_equalities(
        &self,
        site: &CallSite<'_>,
        candidate: &overload::Candidate,
        bindings: &mut HashMap<String, Ty>,
    ) {
        if candidate.type_params.is_empty() || site.args.len() < 2 {
            return;
        }
        let db = self.db;
        for (arg, formal) in site.args.iter().zip(&candidate.params) {
            let Ty::Named(_, params) = formal else {
                continue;
            };
            if params.len() < 2
                || arg.kind() != K::CallExpr
                || !arg
                    .children()
                    .any(|a| a.kind() == K::ArgList && a.children().next().is_none())
            {
                continue;
            }
            let Some((_, Symbol::Bytecode(id))) = self
                .result
                .resolved_symbols
                .iter()
                .find(|(span, _)| *span == arg.text_range())
            else {
                continue;
            };
            let Some(name) = id
                .signature(db)
                .as_deref()
                .and_then(|sig| sig.strip_suffix("()"))
            else {
                continue;
            };
            let Some(decl) = jux_hir::bytecode_class_data(db, id.view(db), id.class_name(db))
            else {
                continue;
            };
            let Some(method) = decl
                .methods
                .iter()
                .find(|m| m.name == name && m.params.is_empty() && !m.type_params.is_empty())
            else {
                continue;
            };
            let Ty::Named(_, outputs) = Ty::parse(&method.return_type) else {
                continue;
            };
            for (k, (param, output)) in params.iter().zip(&outputs).enumerate() {
                let Ty::Named(var, args) = param else {
                    continue;
                };
                if !args.is_empty() || !bindings.get(var).is_some_and(|t| matches!(t,Ty::Named(n,_)if matches!(n.as_str(),"Object"|"java.lang.Object"))){continue;}
                if let Some((_, (peer, _))) =
                    params
                        .iter()
                        .zip(&outputs)
                        .enumerate()
                        .find(|(j, (peer, result))| {
                            *j != k
                                && *result == output
                                && !self.invocation_context().same_type(param, peer)
                        })
                {
                    bindings.insert(var.clone(), infer_jls18::substitute(peer, bindings));
                }
            }
        }
    }
    fn reattribute_arguments(
        &mut self,
        site: &CallSite<'_>,
        candidate: &overload::Candidate,
        bindings: &HashMap<String, Ty>,
    ) -> Vec<Ty> {
        let mut actual = site.actual.to_vec();
        if self.pre_java8() || site.args.iter().any(modifies_flow) {
            return actual;
        }
        let cx = self.invocation_context();
        let formals: Vec<_> = candidate
            .params
            .iter()
            .map(|formal| infer_jls18::substitute(formal, bindings))
            .collect();
        for (index, arg) in site.args.iter().enumerate() {
            if !matches!(
                arg.kind(),
                K::CallExpr | K::NewExpr | K::TernaryExpr | K::ParenExpr
            ) {
                continue;
            }
            let Some(formal) = invocation_formal(candidate, &formals, site.actual, index, &cx)
            else {
                continue;
            };
            if *formal == Ty::Error
                || actual[index] == *formal
                || (actual[index] != Ty::Error
                    && cx.is_assignable(&actual[index], formal)
                    && !arg
                        .descendants()
                        .any(|n| matches!(n.kind(), K::LambdaExpr | K::MethodRefExpr)))
            {
                continue;
            }
            self.clear_argument_facts(arg);
            let vars = self.vars.clone();
            actual[index] = Ty::parse(&self.target_expr(arg, Some(&formal.to_string())).0);
            self.vars = vars;
        }
        actual
    }

    fn clear_argument_facts(&mut self, arg: &SyntaxNode) {
        let range = arg.text_range();
        self.result
            .expr_types
            .retain(|(r, _, _)| !range.contains_range(*r));
        self.result
            .expr_type_ids
            .retain(|(r, _)| !range.contains_range(*r));
        self.result
            .resolved_calls
            .retain(|(r, _)| !range.contains_range(*r));
        self.result
            .resolved_symbols
            .retain(|(r, _)| !range.contains_range(*r));
        self.result
            .invocation_throws
            .retain(|(r, _)| !range.contains_range(*r));
        self.result
            .diagnostics
            .retain(|d| !range.contains_range(d.range));
    }

    fn invocation_result(
        &self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        bindings: &HashMap<String, Ty>,
        kind: Invocation,
    ) -> ResultType {
        let root = method.owner;
        let constructor = matches!(kind, Invocation::Constructor { .. });
        if constructor {
            if matches!(kind, Invocation::Constructor { diamond: true })
                && !root.shape().type_params.is_empty()
            {
                let args = root
                    .shape()
                    .type_params
                    .iter()
                    .map(|p| {
                        bindings
                            .get(p.split_whitespace().next().unwrap_or(p))
                            .cloned()
                            .unwrap_or_else(|| Ty::parse("Object"))
                    })
                    .collect();
                return (
                    Ty::Named(site.method_name.into(), args).to_string(),
                    Nullness::NonNull,
                );
            }
            return unknown();
        }
        let ret = method
            .owner
            .read(&method.declaration.return_type, Some(method.declaration));
        let unchecked = method
            .declaration
            .params
            .iter()
            .zip(site.actual)
            .any(|(p, actual)| {
                let Ty::Named(raw, args) = actual else {
                    return false;
                };
                if !args.is_empty() || !p.ty.contains('<') {
                    return false;
                }
                let Some(owner) =
                    Owner::lookup(self.db, self.body.file(self.db), Some(self.class), actual)
                else {
                    return false;
                };
                owner.is_raw()
                    && self
                        .invocation_context()
                        .strict(&Ty::parse(raw), &Ty::parse(raw_type(&p.ty)))
            });
        let raw_receiver = !site.receiver_ty.is_empty()
            && !site.receiver_ty.contains('<')
            && Owner::lookup(
                self.db,
                self.body.file(self.db),
                Some(self.class),
                &Ty::parse(site.receiver_ty),
            )
            .is_some_and(|owner| owner.is_raw());
        let result = if (unchecked
            && (site.target.is_none() || matches!(&ret,Ty::Named(_,params) if !params.is_empty())))
            || (raw_receiver || root.is_raw())
                && !site.receiver_ty.is_empty()
                && !method
                    .declaration
                    .modifiers
                    .split_whitespace()
                    .any(|m| m == "static")
        {
            root.erased_type(
                &Ty::parse(&method.declaration.return_type),
                method.declaration,
            )
        } else {
            read_type(infer_jls18::substitute(&ret, bindings))
        };
        let mut result = result;
        method
            .owner
            .qualify_external(self.db, self.body.file(self.db), &mut result);
        let mut text = result.to_string();
        if let Some(owner) = method.owner.class()
            && jux_augment::augmented_class(self.db, owner)
                .nested_types
                .iter()
                .any(|n| n.declaration.name == raw_type(&text))
        {
            text = format!("{}.{text}", method.owner.shape().name);
        }
        let marked = method
            .owner
            .class()
            .is_some_and(|id| null_marked(self.db, id, Some(method.declaration)));
        (
            text,
            annotation_nullness(&method.declaration.annotations, marked),
        )
    }

    fn record_selection(
        &mut self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        candidate: &overload::Candidate,
        bindings: &HashMap<String, Ty>,
    ) {
        let db = self.db;
        let file = self.body.file(db);
        let symbol = method.owner.method_symbol(db, file, method.index);
        if let Symbol::Method(id) = symbol
            && method.owner.class().is_some()
        {
            self.result
                .resolved_calls
                .push((site.node.text_range(), id));
        } else {
            self.result
                .resolved_symbols
                .push((site.node.text_range(), symbol));
        }
        let marked = method
            .owner
            .class()
            .is_some_and(|id| null_marked(db, id, Some(method.declaration)));
        self.selected(site, method.declaration, marked, candidate.varargs);
        self.check_conversions(site, method, candidate);
        self.record_throws(site, method, bindings);
        let first_diagnostic = self.result.diagnostics.len();
        let formals: Vec<_> = candidate
            .params
            .iter()
            .map(|formal| infer_jls18::substitute(formal, bindings))
            .collect();
        let cx = type_context(db, file, Some(self.class));
        let expanded = candidate.varargs
            && (site.args.len() != formals.len()
                || site
                    .args
                    .last()
                    .zip(site.actual.last())
                    .zip(formals.last())
                    .is_some_and(|((arg, actual), formal)| {
                        matches!(arg.kind(), K::LambdaExpr | K::MethodRefExpr)
                            || !cx.is_assignable(actual, formal)
                    }));
        for (index, arg) in site.args.iter().enumerate() {
            let formal = if expanded && index >= formals.len().saturating_sub(1) {
                match formals.last() {
                    Some(Ty::Array(component)) => Some(component.as_ref()),
                    _ => None,
                }
            } else {
                formals.get(index)
            };
            let Some(formal) = formal else { continue };
            // A lambda or method reference must implement an accessible
            // interface, even if the method accepting it is accessible.
            if matches!(arg.kind(), K::LambdaExpr | K::MethodRefExpr)
                && let Some(target) = Owner::lookup(db, file, Some(self.class), formal)
                && !target.accessible(db, self.class, &target.shape().modifiers, None)
            {
                self.report(
                    "type/inaccessible-functional-target",
                    format!("functional interface {formal} is not accessible here"),
                    arg,
                    Severity::Error,
                );
                continue;
            }
            match arg.kind() {
                K::MethodRefExpr => self.check_reference(arg, formal),
                K::LambdaExpr => self.check_lambda(arg, formal),
                _ => {}
            }
        }
        if !candidate.type_params.is_empty()
            && self.result.diagnostics[first_diagnostic..].iter().any(|d| {
                matches!(
                    d.code,
                    "type/incompatible-assignment" | "type/incompatible-lambda"
                )
            })
        {
            self.report(
                "type/incompatible-bounds",
                "lambda result conflicts with inferred argument types",
                site.node,
                Severity::Error,
            );
        }
    }
}

fn proven_generic_mismatch(
    tree: &Hierarchy<'_>,
    candidates: &[overload::Candidate],
    site: &CallSite<'_>,
) -> bool {
    tree.complete
        && !site.actual.is_empty()
        && site
            .actual
            .iter()
            .all(|ty| matches!(ty,Ty::Named(_,args) if !args.is_empty()))
        && candidates.iter().all(|c| !c.type_params.is_empty())
}
fn protected_construction(node: &SyntaxNode, method: &Method<'_>) -> bool {
    method
        .declaration
        .modifiers
        .split_whitespace()
        .any(|s| s == "protected")
        && (node.kind() == K::ExplicitCtorInvocation
            || node.children().any(|n| n.kind() == K::ClassBody))
}
fn provisional_arguments<'a>(
    site: &CallSite<'_>,
    candidates: &[overload::Candidate],
    arguments: &'a [overload::Argument],
    resolution: &overload::Resolution,
) -> std::borrow::Cow<'a, [overload::Argument]> {
    let mut provisional = std::borrow::Cow::Borrowed(arguments);
    for (index, arg) in site.args.iter().enumerate() {
        let poly = matches!(
            arg.kind(),
            K::CallExpr | K::NewExpr | K::TernaryExpr | K::ParenExpr
        );
        if !poly {
            continue;
        }
        let implicitly_typed = arg.descendants().any(|n| {
            n.kind() == K::LambdaExpr
                && n.descendants()
                    .any(|p| p.kind() == K::LambdaParam && !p.children().any(|t| type_node(&t)))
        });
        let diamond = arg
            .descendants()
            .any(|n| n.kind() == K::TypeArgList && n.children().next().is_none());
        let concrete = match &site.actual[index] {
            Ty::Named(_, args) => {
                !args.is_empty() && !super::instantiation::contains_object(&site.actual[index])
            }
            _ => false,
        };
        if concrete
            && arg.kind() == K::NewExpr
            && !diamond
            && !implicitly_typed
            && site.args.len() > 1
        {
            continue;
        }
        if (implicitly_typed && candidates.len() > 1 && arg.kind() == K::CallExpr)
            || (*resolution == overload::Resolution::None
                && (diamond
                    || arg.kind() == K::CallExpr
                        && matches!(&site.actual[index],Ty::Named(_,ps) if !ps.is_empty())
                    || candidates.len() == 1
                    || arg.kind() == K::CallExpr
                        && candidates.iter().any(|c| {
                            c.params
                                .get(index)
                                .is_some_and(|t| matches!(t, Ty::Primitive(_)))
                        })))
        {
            provisional.to_mut()[index] = overload::Argument::Typed(Ty::Error);
        }
    }
    provisional
}
fn resolve_invocation(
    site: &CallSite<'_>,
    candidates: &[overload::Candidate],
    arguments: &[overload::Argument],
    cx: &crate::relation::Context<'_>,
) -> (overload::Resolution, bool) {
    let resolution = overload::resolve_with(candidates, arguments, cx);
    if matches!(cx.inference, crate::relation::Inference::Java7 { .. })
        || site.args.iter().any(modifies_flow)
    {
        return (resolution, false);
    }
    let provisional = provisional_arguments(site, candidates, arguments, &resolution);
    if matches!(provisional, std::borrow::Cow::Owned(_)) {
        let tentative = overload::resolve_with(candidates, &provisional, cx);
        if tentative == overload::Resolution::Ambiguous && resolution == overload::Resolution::None
        {
            // A poly call with a reference-only upper bound cannot supply a
            // primitive unless its bound admits a boxed primitive type.
            let mut applicable = candidates
                .iter()
                .enumerate()
                .filter_map(|(index, candidate)| {
                    if candidate
                        .params
                        .iter()
                        .zip(site.actual)
                        .any(|(formal, actual)| match (formal, actual) {
                            (Ty::Array(_), Ty::Named(_, args)) if !args.is_empty() => true,
                            (Ty::Primitive(_), Ty::Named(_, _)) => {
                                !cx.is_assignable(actual, formal)
                            }
                            (Ty::Named(f, _), Ty::Named(a, args)) if !args.is_empty() => {
                                !cx.strict(&Ty::parse(a), &Ty::parse(f))
                                    && !candidate
                                        .type_params
                                        .iter()
                                        .any(|p| super::members::param_name(p) == f)
                            }
                            _ => false,
                        })
                    {
                        return None;
                    }
                    match overload::resolve_with(std::slice::from_ref(candidate), &provisional, cx)
                    {
                        overload::Resolution::Unique(_, b) => {
                            Some(overload::Resolution::Unique(index, b))
                        }
                        _ => None,
                    }
                });
            if let Some(single) = applicable.next()
                && applicable.next().is_none()
            {
                return (single, true);
            }
        }
        if resolution == overload::Resolution::None
            || tentative == overload::Resolution::Ambiguous
                && site.args.iter().any(|arg| {
                    arg.kind() == K::CallExpr
                        && !arg.children().any(|c| c.kind() == K::FieldAccessExpr)
                        && arg
                            .children()
                            .filter(|n| n.kind() == K::ArgList)
                            .flat_map(|a| a.children())
                            .any(|n| n.kind() == K::LambdaExpr)
                })
        {
            return (tentative, true);
        }
    }
    (resolution, false)
}

fn object_method_name(name: &str) -> bool {
    matches!(
        name,
        "getClass"
            | "hashCode"
            | "equals"
            | "toString"
            | "notify"
            | "notifyAll"
            | "wait"
            | "clone"
            | "finalize"
    )
}

fn add_object_method<'db>(
    db: &'db dyn jux_db::SourceDatabase,
    file: jux_db::SourceFile,
    scope: jux_hir::ClassId,
    name: &str,
    tree: &mut Hierarchy<'db>,
) {
    if !object_method_name(name) {
        return;
    }
    let Some(owner) = Owner::lookup(db, file, Some(scope), &Ty::parse("java.lang.Object")) else {
        return;
    };
    let interface = matches!(
        tree.owners[0].shape().kind,
        jux_stub::TypeKind::Interface | jux_stub::TypeKind::Annotation
    );
    if owner.shape().methods.iter().any(|method| {
        method.name == name
            && !method.constructor
            && method
                .modifiers
                .split_whitespace()
                .any(|modifier| modifier == "public")
    }) && (interface || tree.owners.iter().all(|known| !known.same(&owner)))
    {
        tree.owners.push(owner);
    }
}

fn modifies_flow(arg: &SyntaxNode) -> bool {
    std::iter::once(arg.clone())
        .chain(arg.descendants())
        .any(|node| {
            node.kind() == K::AssignExpr
                || (matches!(node.kind(), K::PrefixExpr | K::PostfixExpr)
                    && node
                        .child_tokens()
                        .any(|token| matches!(token.kind(), K::PlusPlus | K::MinusMinus)))
                || (matches!(node.kind(), K::NameExpr | K::FieldAccessExpr)
                    && node.child_tokens().any(|token| {
                        token.kind() == K::Ident
                            && matches!(token.text(), "close" | "requireNonNull")
                    }))
        })
}

fn invocation_formal<'a>(
    candidate: &overload::Candidate,
    formals: &'a [Ty],
    actual: &[Ty],
    index: usize,
    cx: &crate::relation::Context<'_>,
) -> Option<&'a Ty> {
    let last = formals.len().checked_sub(1)?;
    if candidate.varargs
        && index >= last
        && (actual.len() != formals.len() || !cx.is_assignable(&actual[index], &formals[last]))
    {
        return match &formals[last] {
            Ty::Array(component) => Some(component),
            _ => None,
        };
    }
    formals.get(index)
}

// Imported parameter types are relative to the declaration, not to the
// calling file. Do not reinterpret the class's or method's type variables.
fn qualify_declared_type(
    db: &dyn jux_db::SourceDatabase,
    id: jux_hir::ClassId,
    method: &jux_stub::MethodDeclShape,
    ty: &mut Ty,
) {
    match ty {
        Ty::Array(t) | Ty::Wildcard(Some((_, t))) => qualify_declared_type(db, id, method, t),
        Ty::Named(n, args) => {
            let decl = jux_augment::class_members(db, id);
            if !n.contains('.')
                && !method
                    .type_params
                    .iter()
                    .chain(&decl.type_params)
                    .any(|p| super::members::param_name(p) == n)
                && !decl.type_params.iter().any(|p| p == n)
                && jux_hir::resolve_in_class(db, id, n).is_none()
                && let Some((path, _)) = super::binary_type(db, id.file(db), n)
                    .or_else(|| super::members::inherited_binary(db, id, n))
                && !path.starts_with("java.lang.")
            {
                *n = path;
            }
            for arg in args {
                qualify_declared_type(db, id, method, arg);
            }
        }
        _ => {}
    }
}

fn qualify_member_params(
    db: &dyn jux_db::SourceDatabase,
    caller: jux_db::SourceFile,
    site: &CallSite<'_>,
    methods: &[Method<'_>],
    candidates: &mut [overload::Candidate],
) {
    // A parameter can refer to a type in the declaring class that is
    // only visible by its qualified name at the call site, even inside
    // another type's arguments (e.g. List<Owner.Entry>).
    fn qualify(db: &dyn jux_db::SourceDatabase, owner: &Owner<'_>, param: &mut Ty, actual: &Ty) {
        match (param, actual) {
            (Ty::Named(n, params), Ty::Named(a, args)) => {
                if let Some((_, inner)) = a.rsplit_once('.')
                    && inner == n
                    && let Some(id) = owner.class()
                    && jux_hir::resolve_in_class(db, id, n)
                        .is_some_and(|member| jux_hir::resolve_in_class(db, id, a) == Some(member))
                {
                    n.clone_from(a);
                }
                for (nested, value) in params.iter_mut().zip(args) {
                    qualify(db, owner, nested, value);
                }
            }
            (Ty::Array(p), Ty::Array(a)) => qualify(db, owner, p, a),
            (Ty::Array(p), a) => qualify(db, owner, p, a),
            (Ty::Named(n, _), Ty::Error) if declared_member(db, owner, n) => {
                *n = format!("{}.{n}", owner.shape().name);
            }
            _ => {}
        }
    }
    fn declared_member(db: &dyn jux_db::SourceDatabase, owner: &Owner<'_>, name: &str) -> bool {
        owner.class().is_some_and(|id| {
            file_decl_shape(db, id.file(db))
                .types
                .iter()
                .any(|ty| ty.parent == Some(id.index(db)) && ty.name == name)
        })
    }
    for (method, candidate) in methods.iter().zip(candidates) {
        let Some(id) = method.owner.class() else {
            continue;
        };
        if id.file(db) != caller {
            for param in &mut candidate.params {
                method.owner.qualify_nested(db, param);
            }
        }
        for param in &mut candidate.params {
            qualify_declared_type(db, id, method.declaration, param);
        }
        for (param, actual) in candidate.params.iter_mut().zip(site.actual) {
            qualify(db, method.owner, param, actual);
        }
    }
}
fn prepare_candidates(
    root: &Owner<'_>,
    site: &CallSite<'_>,
    kind: Invocation,
    methods: &[Method<'_>],
    candidates: &mut [overload::Candidate],
) {
    for candidate in &mut *candidates {
        for (param, arg) in candidate.params.iter_mut().zip(site.args) {
            if matches!(arg.kind(), K::LambdaExpr | K::MethodRefExpr)
                && let Ty::Named(n, args) = param
                && args.is_empty()
                && let Some((_, upper)) = candidate
                    .type_params
                    .iter()
                    .filter_map(|p| p.split_once(" extends "))
                    .find(|(v, b)| v == n && b.contains('&'))
            {
                *param = Ty::Named(upper.into(), Vec::new());
            }
        }
    }
    for candidate in &mut *candidates {
        candidate.type_params.retain(|p|!p.contains('&')||!candidate.params.iter().any(|ty|matches!(ty,Ty::Named(n,_)if p.split_once(" extends ").is_some_and(|(_,upper)|upper==n))));
    }
    if matches!(kind, Invocation::Constructor { diamond: true }) {
        for candidate in &mut *candidates {
            candidate
                .type_params
                .extend(root.shape().type_params.iter().cloned());
        }
    }
    if root.is_raw()
        && (!site.receiver_ty.is_empty()
            || matches!(kind, Invocation::Constructor { .. }) && root.binary())
        && !matches!(kind, Invocation::Constructor { diamond: true })
        && !site.receiver_ty.ends_with("<>")
    {
        for (candidate, method) in candidates.iter_mut().zip(methods) {
            if std::ptr::eq(root, method.owner)
                && !method
                    .declaration
                    .modifiers
                    .split_whitespace()
                    .any(|m| m == "static")
            {
                for param in &mut candidate.params {
                    *param = root.erased_type(param, method.declaration);
                }
                candidate.type_params.clear();
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Invocation {
    /// An ordinary (possibly implicit) method call.
    Method,
    Super,
    Constructor {
        diamond: bool,
    },
}

//! Invocation type inference after overload selection (JLS 18.5.2).

use super::members::{Hierarchy, Method, Owner, param_name};
use super::{
    CallSite, Checker, Ty, expression, name, nest_host, scoped_class, type_context, type_node,
};
use crate::{infer_jls18, overload::Candidate};
use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use std::collections::HashMap;

fn method_references<'a>(
    site: &'a CallSite<'_>,
    params: &'a [Ty],
) -> impl Iterator<Item = (&'a SyntaxNode, &'a Ty)> {
    site.args
        .iter()
        .zip(params)
        .filter(|(arg, _)| arg.kind() == K::MethodRefExpr)
}
fn project_receiver(
    receiver_ty: &mut Ty,
    first: Option<&Ty>,
    bindings: &HashMap<String, Ty>,
    cx: &crate::relation::Context<'_>,
) {
    if let Ty::Named(n, params) = &*receiver_ty
        && params.is_empty()
        && let Some(first) = first
    {
        let first = super::members::read_type(infer_jls18::substitute(first, bindings));
        if matches!(&first,Ty::Named(name,args)if cx.same_class(name,n)&&!args.is_empty()) {
            *receiver_ty = first;
        } else if let Some(view) = cx.project(&first, n) {
            *receiver_ty = view;
        }
    }
}
fn exact_reference<'a, 'db>(
    db: &'db dyn jux_db::SourceDatabase,
    tree: &'a Hierarchy<'db>,
    selector: &str,
    bound: bool,
    arity: usize,
) -> Option<(Method<'a>, bool)> {
    let (records, _) = tree.methods(db, Some(selector), false);
    let mut methods = records.into_iter().filter(|item| {
        let m = item.declaration;
        let is_static = m.modifiers.split_whitespace().any(|s| s == "static");
        !(bound && is_static) && m.params.len() + usize::from(!bound && !is_static) == arity
    });
    let item = methods.next()?;
    let Some(next) = methods.next() else {
        return Some((item, true));
    };
    let result = item
        .owner
        .apply(&item.declaration.return_type, Some(item.declaration));
    let same_result = |other: &Method<'_>| {
        other.declaration.type_params.is_empty()
            && other
                .owner
                .apply(&other.declaration.return_type, Some(other.declaration))
                == result
    };
    (item.declaration.type_params.is_empty()
        && same_result(&next)
        && methods.all(|m| same_result(&m)))
    .then_some((item, false))
}
fn raw_conversion(actual: &Ty, formal: &Ty) -> bool {
    matches!((actual,formal),(Ty::Named(_,a),Ty::Named(_,p)) if a.is_empty()&&!p.is_empty())
}

fn mentions(ty: &Ty, variable: &str) -> bool {
    match ty {
        Ty::Named(n, args) => n == variable || args.iter().any(|t| mentions(t, variable)),
        Ty::Array(t) | Ty::Wildcard(Some((_, t))) => mentions(t, variable),
        _ => false,
    }
}

fn merge_reference_bindings(
    bindings: &mut HashMap<String, Ty>,
    inferred: HashMap<String, Ty>,
    formal: &Ty,
    candidate: &Candidate,
    site: &CallSite<'_>,
) {
    for (key, value) in inferred {
        let constrained = candidate
            .params
            .iter()
            .zip(site.actual)
            .any(|(param, actual)| {
                *actual != Ty::Error && !contains_object(actual) && mentions(param, &key)
            });
        if mentions(formal, &key)
            && !constrained
            && !(matches!(&value,Ty::Named(_,a)if a.is_empty())
                && bindings
                    .get(&key)
                    .is_some_and(|ty| matches!(ty,Ty::Named(_,a)if !a.is_empty())))
        {
            bindings.insert(key, value);
        }
    }
}

fn merge_reference_inputs(
    bindings: &mut HashMap<String, Ty>,
    candidate: &Candidate,
    site: &CallSite<'_>,
    actual: &[Ty],
    method: &Candidate,
    cx: &crate::relation::Context<'_>,
) {
    if !method.type_params.is_empty() || method.params.len() != actual.len() {
        return;
    }
    let constraints: Vec<_> = actual.iter().zip(&method.params).collect();
    if let Some(inferred) =
        infer_jls18::infer_upper_constraints(&candidate.type_params, &constraints, cx)
    {
        for (key, value) in inferred {
            if let Some(descriptor) = actual.iter().find(|ty| mentions(ty, &key)) {
                merge_reference_bindings(
                    bindings,
                    HashMap::from([(key, value)]),
                    descriptor,
                    candidate,
                    site,
                );
            }
        }
    }
}

// When the same return variable supplies both positions in e.g. F<X,X>,
// target containment implies lower <: X <: upper, not a raw conversion.
fn incompatible_target_bounds(
    cx: &crate::relation::Context<'_>,
    ret: &Ty,
    expected: &Ty,
    candidate: &Candidate,
) -> bool {
    use crate::ty::Bound;
    let (Ty::Named(a, vars), Ty::Named(b, args)) = (ret, expected) else {
        return false;
    };
    if !cx.same_class(a, b) {
        return false;
    }
    for (var, arg) in vars.iter().zip(args) {
        let (Ty::Named(n, params), Ty::Wildcard(Some((Bound::Super, lower)))) = (var, arg) else {
            continue;
        };
        if !params.is_empty() || !candidate.type_params.iter().any(|p| param_name(p) == n) {
            continue;
        }
        if vars.iter().zip(args).any(|(other,arg)|other==var&&matches!(arg,Ty::Wildcard(Some((Bound::Extends,upper)))if raw_conversion(lower,upper)&&!cx.contained_subtype(lower,upper))){return true;}
    }
    false
}
fn infer_lower_target(
    cx: &crate::relation::Context<'_>,
    ret: &Ty,
    expected: &Ty,
    candidate: &Candidate,
    actual: &[Ty],
    bindings: &mut HashMap<String, Ty>,
) {
    if let (Ty::Named(a, vars), Ty::Named(b, args)) = (ret, expected)
        && cx.same_class(a, b)
        && vars.len() == args.len()
    {
        for (v, arg) in vars.iter().zip(args) {
            if let (Ty::Named(key, params), Ty::Wildcard(Some((crate::ty::Bound::Super, value)))) =
                (v, arg)
                && params.is_empty()
                && bindings.contains_key(key)
                && candidate
                    .params
                    .iter()
                    .zip(actual.iter())
                    .all(|(p, t)| !mentions(p, key) || *t == Ty::Error)
            {
                bindings.insert(
                    key.clone(),
                    super::members::read_type(value.as_ref().clone()),
                );
            }
        }
    }
}
fn merge_contextual_bindings(bindings: &mut HashMap<String, Ty>, contextual: HashMap<String, Ty>) {
    for (key, value) in contextual {
        let unconstrained = matches!(&value, Ty::Named(name, args)
            if args.is_empty() && matches!(name.as_str(), "Object" | "java.lang.Object"));
        if !unconstrained || !bindings.contains_key(&key) {
            bindings.insert(key, value);
        }
    }
}

fn refine_captures(
    site: &CallSite<'_>,
    candidate: &Candidate,
    bindings: &mut HashMap<String, Ty>,
    ret: &Ty,
) {
    for decl in &candidate.type_params {
        let key = param_name(decl);
        if let Some((_, upper)) = decl.split_once(" extends ")
            && upper.contains('&')
            && site.target.is_none()
            && !candidate.params.iter().any(|ty| mentions(ty, key))
        {
            bindings.insert(key.into(), Ty::parse(upper));
        }
    }
    for ((arg, actual), formal) in site.args.iter().zip(site.actual).zip(&candidate.params) {
        if let (Ty::Named(_, params), Ty::Named(_, args)) = (formal, actual) {
            for (param, value) in params.iter().zip(args) {
                if let Ty::Wildcard(Some((_, bound))) = param
                    && let Ty::Named(var, _) = bound.as_ref()
                    && bindings.contains_key(var)
                    && arg.kind() == K::CallExpr
                    && !(site.target.is_some() && site.receiver_ty.ends_with("<>"))
                    && (!matches!(param, Ty::Wildcard(Some((crate::ty::Bound::Super, _))))
                        || matches!(ret,Ty::Named(name,_)if name==var))
                    && matches!(value, Ty::Wildcard(_))
                {
                    bindings.insert(var.clone(), value.clone());
                }
            }
        }
    }
}

fn context_formals<'a>(
    site: &CallSite<'_>,
    candidate: &'a Candidate,
) -> std::borrow::Cow<'a, [Ty]> {
    if candidate.varargs
        && let Some((Ty::Array(t), fixed)) = candidate.params.split_last()
        && (site.args.len() != candidate.params.len()
            || !matches!(site.actual.last(), Some(Ty::Array(_))))
    {
        let mut expanded = fixed.to_vec();
        expanded.resize(site.args.len(), (**t).clone());
        return expanded.into();
    }
    candidate.params.as_slice().into()
}
pub(super) fn contains_object(ty: &Ty) -> bool {
    match ty {
        Ty::Named(n, args) => {
            matches!(n.as_str(), "Object" | "java.lang.Object") || args.iter().any(contains_object)
        }
        Ty::Array(element) => contains_object(element),
        _ => false,
    }
}
fn provisional_inputs<'a>(site: &CallSite<'a>) -> std::borrow::Cow<'a, [Ty]> {
    // A nested poly expression has only a provisional standalone type.
    // Constrain the outer invocation first, then check the expression
    // against the instantiated formal in finish_selection.
    let mut actual = std::borrow::Cow::Borrowed(site.actual);
    for (i, arg) in site.args.iter().enumerate() {
        if matches!(arg.kind(), K::CallExpr | K::NewExpr | K::ParenExpr)
            && contains_object(&site.actual[i])
            && (arg.kind() == K::CallExpr
                && arg
                    .children()
                    .any(|n| n.kind() == K::ArgList && n.children().next().is_none())
                || arg.descendants().any(|n| {
                    matches!(n.kind(), K::LambdaExpr | K::MethodRefExpr)
                        || n.kind() == K::TypeArgList && n.children().next().is_none()
                }))
        {
            actual.to_mut()[i] = Ty::Error;
        }
    }

    actual
}
impl Checker<'_> {
    fn diamond_target(
        &self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        candidate: &Candidate,
    ) -> Option<HashMap<String, Ty>> {
        let target = Ty::parse(site.target?);
        let Ty::Named(base, _) = &target else {
            return None;
        };
        if !site.receiver_ty.ends_with("<>") {
            return None;
        }
        let cx = self.invocation_context();
        let result = Ty::Named(
            site.method_name.into(),
            method
                .owner
                .shape()
                .type_params
                .iter()
                .map(|p| Ty::parse(param_name(p)))
                .collect(),
        );
        let projected = cx.project(&result, base)?;
        infer_jls18::infer_target(
            &candidate.type_params,
            &candidate.params,
            &provisional_inputs(site),
            &cx,
            &projected,
            &target,
        )
    }
    fn instantiate_java7(
        &mut self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        ret: &Ty,
        bindings: &mut HashMap<String, Ty>,
    ) {
        let Some(target) = site.target.filter(|s| !s.is_empty()) else {
            return;
        };
        let cx = self.invocation_context();
        let expected = Ty::parse(target);
        let raw = raw_conversion(ret, &expected)
            && matches!((ret,&expected),(Ty::Named(a,_),Ty::Named(b,_)) if cx.same_class(a,b));
        if !raw
            && !candidate
                .type_params
                .iter()
                .any(|p| mentions(ret, param_name(p)))
        {
            return;
        }
        if !raw
            && let Some(inferred) = infer_jls18::infer_target(
                &candidate.type_params,
                &context_formals(site, candidate),
                site.actual,
                &cx,
                ret,
                &expected,
            )
        {
            *bindings = inferred;
        } else {
            self.report(
                "type/incompatible-bounds",
                format!("inferred result cannot satisfy {target}"),
                site.node,
                Severity::Error,
            );
        }
    }
    pub(super) fn instantiate(
        &mut self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        candidate: &Candidate,
        mut bindings: HashMap<String, Ty>,
    ) -> HashMap<String, Ty> {
        let decl = method.declaration;
        let ret = method.owner.apply(&decl.return_type, Some(decl));
        if candidate.type_params.is_empty() {
            return bindings;
        }
        if self.pre_java8() {
            if decl.constructor {
                if let Some(resolved) = self.diamond_target(site, method, candidate) {
                    bindings = resolved;
                }
            } else {
                self.instantiate_java7(site, candidate, &ret, &mut bindings);
            }
            return bindings;
        }
        let cx = self.invocation_context();
        let actual = provisional_inputs(site);
        if matches!(actual, std::borrow::Cow::Owned(_))
            && let Some(inferred) = infer_jls18::infer_with(
                &candidate.type_params,
                &context_formals(site, candidate),
                &actual,
                &cx,
            )
        {
            for (var, ty) in inferred {
                if !contains_object(&ty) {
                    bindings.insert(var, ty);
                }
            }
        }
        if decl.constructor
            && let Some(resolved) = self.diamond_target(site, method, candidate)
        {
            bindings = resolved;
        }
        self.lambda_constraints(site, candidate, &mut bindings);
        if let Some(target) = site.target.filter(|t| !t.is_empty() && !decl.constructor)
            && candidate
                .type_params
                .iter()
                .any(|p| mentions(&ret, param_name(p)))
        {
            self.apply_target(site, candidate, &ret, target, &actual, &mut bindings);
        }
        self.reference_constraints(site, candidate, &mut bindings);
        self.nested_factory_constraints(site, candidate, &mut bindings);
        self.check_inferred_bounds(site, candidate, &bindings);
        refine_captures(site, candidate, &mut bindings, &ret);
        bindings
    }

    fn nested_factory_constraints(
        &mut self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
    ) {
        for ((arg, actual), formal) in site.args.iter().zip(site.actual).zip(&candidate.params) {
            if arg.kind() != K::CallExpr
                || !contains_object(actual)
                || !arg
                    .children()
                    .any(|n| n.kind() == K::ArgList && n.children().next().is_none())
            {
                continue;
            }
            let target = infer_jls18::substitute(formal, bindings);
            let types = self.result.expr_types.len();
            let type_ids = self.result.expr_type_ids.len();
            let calls = self.result.resolved_calls.len();
            let symbols = self.result.resolved_symbols.len();
            let throws = self.result.invocation_throws.len();
            let diagnostics = self.result.diagnostics.len();
            let vars = self.vars.clone();
            let result = Ty::parse(&self.target_expr(arg, Some(&target.to_string())).0);
            self.vars = vars;
            self.result.expr_types.truncate(types);
            self.result.expr_type_ids.truncate(type_ids);
            self.result.resolved_calls.truncate(calls);
            self.result.resolved_symbols.truncate(symbols);
            self.result.invocation_throws.truncate(throws);
            self.result.diagnostics.truncate(diagnostics);
            if let Some(inferred) = infer_jls18::infer_with(
                &candidate.type_params,
                std::slice::from_ref(formal),
                std::slice::from_ref(&result),
                &self.invocation_context(),
            ) {
                merge_reference_bindings(bindings, inferred, formal, candidate, site);
            }
        }
    }

    fn incompatible_argument_bound(
        &self,
        cx: &crate::relation::Context<'_>,
        site: &CallSite<'_>,
        candidate: &Candidate,
        ret: &Ty,
        expected: &Ty,
    ) -> bool {
        candidate
            .params
            .iter()
            .zip(site.actual)
            .zip(site.args)
            .any(|((param, actual), arg)| {
                param == ret
                    && arg.kind() == K::NewExpr
                    && !arg.children().any(|n| n.kind() == K::ClassBody)
                    && [actual, expected].into_iter().all(|ty| {
                        Owner::lookup(self.db, self.body.file(self.db), Some(self.class), ty)
                            .is_some_and(|o| o.class().is_some() && !o.interface())
                    })
                    && !cx.is_assignable(actual, expected)
            })
    }

    fn apply_target(
        &mut self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        ret: &Ty,
        target: &str,
        actual: &[Ty],
        bindings: &mut HashMap<String, Ty>,
    ) {
        let cx = self.invocation_context();
        let expected = Ty::parse(target);
        if incompatible_target_bounds(&cx, ret, &expected, candidate) {
            self.report(
                "type/incompatible-bounds",
                format!("raw conversion cannot satisfy {target}"),
                site.node,
                Severity::Error,
            );
            return;
        }
        infer_lower_target(&cx, ret, &expected, candidate, actual, bindings);
        if let Some(contextual) = infer_jls18::infer_target(
            &candidate.type_params,
            &context_formals(site, candidate),
            actual,
            &cx,
            ret,
            &expected,
        ) {
            merge_contextual_bindings(bindings, contextual);
        } else if let Ty::Named(var, ps) = ret
            && ps.is_empty()
            && let Some(value) = bindings.get(var)
            && !candidate.params.iter().any(|p| mentions(p, var))
            && [value, &expected].into_iter().all(|ty| {
                Owner::lookup(self.db, self.body.file(self.db), Some(self.class), ty)
                    .is_some_and(|o| o.interface())
            })
        {
            // The inferred greatest lower bound can implement both interfaces.
            bindings.insert(var.clone(), expected);
        } else if matches!(ret,Ty::Named(v,t) if t.is_empty() && candidate.type_params.iter().any(|p|p.split_once(" extends ").is_some_and(|(name,bound)|name==v && bindings.contains_key(bound))))
            && !cx.is_assignable(&infer_jls18::substitute(ret, bindings), &expected)
        {
            self.report(
                "type/incompatible-bounds",
                format!("inferred return type cannot satisfy {target}"),
                site.node,
                Severity::Error,
            );
        } else if matches!(ret,Ty::Named(var,t) if t.is_empty()&&bindings.contains_key(var))
            && self.incompatible_argument_bound(&cx, site, candidate, ret, &expected)
        {
            self.report(
                "type/incompatible-bounds",
                format!("inferred lower bound is not a subtype of {target}"),
                site.node,
                Severity::Error,
            );
        } else if matches!(&expected, Ty::Array(_))
            && matches!(ret,Ty::Named(var,_) if bindings.contains_key(var))
            && site
                .actual
                .iter()
                .any(|a| matches!(a, Ty::Array(_)) && !cx.is_assignable(a, &expected))
        {
            self.report(
                "type/incompatible-bounds",
                format!("inferred array elements do not satisfy {target}"),
                site.node,
                Severity::Error,
            );
        } else if super::known_final_type(&expected)
            && !cx.is_assignable(&infer_jls18::substitute(ret, bindings), &expected)
            && matches!(ret,Ty::Named(var,_) if bindings.contains_key(var))
            && !candidate.varargs
            && site.args.iter().all(|a| a.kind() == K::CallExpr)
            && !site.args.is_empty()
        {
            self.report(
                "type/incompatible-bounds",
                format!("invocation argument does not satisfy {target}"),
                site.node,
                Severity::Error,
            );
        } else if let (Ty::Named(a, _), Ty::Named(b, args)) = (ret, &expected)
            && cx.same_class(a, b)
            && !candidate.varargs
            && args.iter().any(|arg| match arg {
                Ty::Named(n, _) => super::known_final_type(arg) || n == "Object",
                Ty::Wildcard(Some((_, bound))) => super::known_final_type(bound),
                _ => false,
            })
            && !site.args.iter().any(|arg| {
                arg.kind() == K::CallExpr
                    || (arg.kind() == K::NewExpr
                        && arg
                            .children()
                            .find(type_node)
                            .is_some_and(|n| name(&n).ends_with("<>")))
            })
        {
            self.report(
                "type/incompatible-bounds",
                format!("inference constraints conflict with {target}"),
                site.node,
                Severity::Error,
            );
        }
    }
    // An invariant C<X> returned from an I<?> has the receiver's fresh X,
    // not a fresh unbounded wildcard from C. Compare both bounds with the
    // very same symbolic parameter as witness for this existential type.
    pub(super) fn captured_argument_satisfies(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
    ) -> bool {
        let ([Ty::Named(from, actual)], [Ty::Named(to, formals)], [decl], [arg]) = (
            site.actual,
            candidate.params.as_slice(),
            candidate.type_params.as_slice(),
            site.args,
        ) else {
            return false;
        };
        let cx = self.invocation_context();
        if !cx.same_class(from, to)
            || actual.as_slice() != [Ty::Wildcard(None)]
            || arg.kind() != K::CallExpr
        {
            return false;
        }
        let (Some((var, bound)), [Ty::Named(formal, params)]) =
            (decl.split_once(" extends "), formals.as_slice())
        else {
            return false;
        };
        if var != formal || !params.is_empty() {
            return false;
        }
        let Some((_, id)) = self
            .result
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == arg.text_range())
        else {
            return false;
        };
        let owner = jux_augment::class_members(self.db, id.class(self.db));
        let Some(method) = owner.methods.get(id.index(self.db) as usize) else {
            return false;
        };
        let Ty::Named(_, args) = Ty::parse(&method.return_type) else {
            return false;
        };
        let [Ty::Named(name, ps)] = args.as_slice() else {
            return false;
        };
        if !ps.is_empty() || method.type_params.iter().any(|p| param_name(p) == name) {
            return false;
        }
        let Some((_, upper)) = owner
            .type_params
            .iter()
            .filter_map(|s| s.split_once(" extends "))
            .find(|(p, _)| p == name)
        else {
            return false;
        };
        let required = infer_jls18::substitute(
            &Ty::parse(bound),
            &HashMap::from([(var.to_owned(), Ty::parse(name))]),
        );
        cx.contained_subtype(&Ty::parse(upper), &required)
    }
    fn check_inferred_bounds(
        &mut self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &HashMap<String, Ty>,
    ) {
        let cx = self.invocation_context();
        for decl in &candidate.type_params {
            let Some((key, bound)) = decl.split_once(" extends ") else {
                continue;
            };
            let Some(ty) = bindings.get(key) else {
                continue;
            };
            let bound = Ty::parse(bound);
            if mentions(&bound, key)
                && site.args.iter().any(|a| a.kind() == K::LambdaExpr)
                && let Some(owner) =
                    Owner::lookup(self.db, self.body.file(self.db), Some(self.class), ty)
                && owner.is_raw()
                && let Ty::Named(base, _) = &bound
                && let Some(Ty::Named(_, projected)) = cx.project(ty, base)
                && projected.is_empty()
            {
                self.report(
                    "type/incompatible-bounds",
                    format!("raw type {ty} does not satisfy {bound}"),
                    site.node,
                    Severity::Error,
                );
            }
        }
    }
    fn infer_thrown_type(&self, formal: &Ty, arg: &SyntaxNode, bindings: &mut HashMap<String, Ty>) {
        if let Ty::Named(_, types) = formal
            && let Some(root) =
                Owner::lookup(self.db, self.body.file(self.db), Some(self.class), formal)
        {
            for (class_param, variable) in root.shape().type_params.iter().zip(types) {
                let Ty::Named(key, _) = variable else {
                    continue;
                };
                if root
                    .shape()
                    .methods
                    .iter()
                    .any(|m| m.throws.iter().any(|ty| ty == param_name(class_param)))
                    && matches!(bindings.get(key),Some(Ty::Named(name,_)) if matches!(name.trim_start_matches("java.lang."),"Exception"|"Throwable"|"Object"))
                {
                    bindings.insert(
                        key.clone(),
                        self.lambda_exception(arg)
                            .unwrap_or_else(|| Ty::parse("RuntimeException")),
                    );
                }
            }
        }
    }
    fn lambda_constraints(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
    ) {
        let cx = self.invocation_context();
        for (arg, formal) in site
            .args
            .iter()
            .zip(context_formals(site, candidate).iter())
        {
            if !matches!(arg.kind(), K::LambdaExpr | K::MethodRefExpr) {
                continue;
            }
            let Some((params, output)) = cx.functional(formal) else {
                continue;
            };
            self.infer_thrown_type(formal, arg, bindings);
            if let Some(literal) = arg.children().find(|n| n.kind() == K::LiteralExpr)
                && let Ty::Named(key, ps) = &output
                && ps.is_empty()
                && bindings.contains_key(key)
            {
                let value = super::literal(&literal).0;
                if !value.is_empty()
                    && value != "null"
                    && let Some(inferred) = infer_jls18::infer_with(
                        &candidate.type_params,
                        std::slice::from_ref(&output),
                        &[Ty::parse(&value)],
                        &cx,
                    )
                {
                    for (var, val) in inferred {
                        if var == *key
                            || candidate.type_params.iter().any(|p| {
                                p.split_once(" extends ") == Some((var.as_str(), key.as_str()))
                            })
                        {
                            bindings.insert(var, val);
                        }
                    }
                }
            }
            let lambda = arg.children().find(|p| p.kind() == K::LambdaParamList);
            for (param, ty) in lambda
                .as_ref()
                .unwrap_or(arg)
                .children()
                .filter(|p| p.kind() == K::LambdaParam)
                .zip(&params)
            {
                let Some(declared) = param
                    .children()
                    .find(type_node)
                    .filter(|d| d.kind() != K::VarType)
                else {
                    continue;
                };
                let actual = Ty::parse(&declared.to_full_string());
                if let Some(inferred) = infer_jls18::infer_with(
                    &candidate.type_params,
                    std::slice::from_ref(ty),
                    std::slice::from_ref(&actual),
                    &cx,
                ) {
                    // For an explicitly typed lambda against F<? extends X>,
                    // the lambda's ground type contributes a lower bound on X.
                    for (key, value) in &inferred {
                        if let Ty::Named(_,args)=formal && args.iter().any(|t|matches!(t,Ty::Wildcard(Some((crate::ty::Bound::Extends,v)))if mentions(v,key))) && let Some(prior)=bindings.get(key) && !cx.is_assignable(value,prior) && !cx.is_assignable(prior,value) {
                            bindings.insert(key.clone(),Ty::parse("Object"));
                        }
                    }
                    merge_reference_bindings(bindings, inferred, ty, candidate, site);
                }
            }
        }
    }
    pub(super) fn infer_lambda_results(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
    ) {
        if candidate.type_params.is_empty()
            || site.target.is_some()
            || !site.args.iter().any(|a| a.kind() == K::LambdaExpr)
        {
            return;
        }
        let cx = self.invocation_context();
        for (arg, formal) in site
            .args
            .iter()
            .zip(context_formals(site, candidate).iter())
        {
            if arg.kind() != K::LambdaExpr {
                continue;
            }
            let Some((_, result)) = cx.functional(formal) else {
                continue;
            };
            let Some(body) = arg.children().find(expression).or_else(|| {
                arg.children()
                    .find(|n| n.kind() == K::Block)?
                    .children()
                    .find(|n| n.kind() == K::ReturnStmt)?
                    .children()
                    .find(expression)
            }) else {
                continue;
            };
            let Some((_, ty, _)) = self
                .result
                .expr_types
                .iter()
                .rev()
                .find(|(r, _, _)| *r == body.text_range())
            else {
                continue;
            };
            if !ty.is_empty()
                && ty != "void"
                && let Some(inferred) = infer_jls18::infer_with(
                    &candidate.type_params,
                    std::slice::from_ref(&result),
                    &[Ty::parse(ty)],
                    &cx,
                )
            {
                merge_reference_bindings(bindings, inferred, &result, candidate, site);
            }
        }
    }
    fn constraint_receiver(&self, arg: &SyntaxNode, receiver: &str) -> (bool, Ty) {
        if receiver == "this" {
            let owner = Owner::source(self.db, self.class);
            let args = owner
                .shape()
                .type_params
                .iter()
                .map(|p| Ty::parse(param_name(p)))
                .collect();
            return (true, Ty::Named(owner.shape().name.clone(), args));
        }
        if let Some(var) = self.vars.get(receiver) {
            return (true, Ty::parse(&var.ty));
        }
        if let Some(created) = arg
            .children()
            .find(|n| n.kind() == K::NewExpr)
            .and_then(|n| n.children().find(type_node))
        {
            return (true, Ty::parse(&name(&created)));
        }
        (false, Ty::parse(receiver))
    }
    fn constructor_reference_constraints(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
        tree: &Hierarchy<'_>,
        receiver: &Ty,
        descriptor: (&[Ty], &Ty),
    ) {
        let (args, expected) = descriptor;
        let (_, constructors) = tree.methods(self.db, None, true);
        let mut matching = constructors.iter().filter(|constructor| {
            !constructor.varargs
                && constructor.type_params.is_empty()
                && constructor.params.len() == args.len()
        });
        let Some(constructor) = matching.next().filter(|_| matching.next().is_none()) else {
            return;
        };
        let mut formals = context_formals(site, candidate).into_owned();
        let mut inputs = provisional_inputs(site).into_owned();
        formals.push(expected.clone());
        inputs.push(receiver.clone());
        let constraints: Vec<_> = args.iter().zip(&constructor.params).collect();
        if let Some(inferred) = infer_jls18::infer_with_upper_constraints(
            &candidate.type_params,
            &formals,
            &inputs,
            &constraints,
            &self.invocation_context(),
        ) {
            for (key, value) in inferred {
                if mentions(expected, &key) || args.iter().any(|arg| mentions(arg, &key)) {
                    bindings.insert(key, value);
                }
            }
        }
    }

    fn array_reference_constraints(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
        receiver: &str,
        expected: &Ty,
    ) {
        if let Some(inferred) = infer_jls18::infer_with(
            &candidate.type_params,
            std::slice::from_ref(expected),
            &[Ty::parse(receiver)],
            &self.invocation_context(),
        ) {
            merge_reference_bindings(bindings, inferred, expected, candidate, site);
        }
    }

    fn reference_hierarchy<'a>(&'a self, root: Owner<'a>, selector: &str) -> Hierarchy<'a> {
        let db = self.db;
        let file = self.body.file(db);
        let mut tree = Hierarchy::new(db, file, root);
        if !tree.has_method(selector)
            && let Some(object) =
                Owner::lookup(db, file, Some(self.class), &Ty::parse("java.lang.Object"))
            && object.shape().methods.iter().any(|decl| {
                decl.name == selector
                    && decl
                        .modifiers
                        .split_whitespace()
                        .any(|flag| flag == "public")
            })
            && tree.owners.iter().all(|owner| !owner.same(&object))
        {
            tree.owners.push(object);
        }
        tree
    }

    fn reference_constraints(
        &self,
        site: &CallSite<'_>,
        candidate: &Candidate,
        bindings: &mut HashMap<String, Ty>,
    ) {
        let db = self.db;
        let file = self.body.file(db);
        let cx = self.invocation_context();
        for (arg, param) in method_references(site, &candidate.params) {
            let text = name(arg);
            let Some((receiver, selector)) = text.split_once("::") else {
                continue;
            };
            let Some((args, expected)) = cx.functional(param) else {
                continue;
            };
            if selector == "new" && receiver.ends_with("[]") {
                self.array_reference_constraints(site, candidate, bindings, receiver, &expected);
                continue;
            }
            let (bound, mut receiver_ty) = self.constraint_receiver(arg, receiver);
            if !bound {
                project_receiver(&mut receiver_ty, args.first(), bindings, &cx);
            }
            let Some(root) = Owner::lookup(db, file, Some(self.class), &receiver_ty) else {
                if !bound
                    && let Some(first) = args.first()
                    && self.method_receiver_bound(receiver, selector).is_some()
                    && let Some(inferred) = infer_jls18::infer_with(
                        &candidate.type_params,
                        std::slice::from_ref(first),
                        std::slice::from_ref(&receiver_ty),
                        &cx,
                    )
                {
                    merge_reference_bindings(bindings, inferred, first, candidate, site);
                }
                continue;
            };
            let tree = self.reference_hierarchy(root, selector);
            if selector == "new" && !bound {
                self.constructor_reference_constraints(
                    site,
                    candidate,
                    bindings,
                    &tree,
                    &receiver_ty,
                    (&args, &expected),
                );
                continue;
            }
            if let Some((item, exact)) = exact_reference(db, &tree, selector, bound, args.len()) {
                let decl = item.declaration;
                let root = item.owner;
                let is_static = decl.modifiers.split_whitespace().any(|m| m == "static");
                let actual = if !bound && !is_static {
                    let Some((first, tail)) = args.split_first() else {
                        continue;
                    };
                    if let Some(inferred) = infer_jls18::infer_with(
                        &candidate.type_params,
                        std::slice::from_ref(first),
                        std::slice::from_ref(&receiver_ty),
                        &cx,
                    ) {
                        merge_reference_bindings(bindings, inferred, first, candidate, site);
                    }
                    tail
                } else {
                    &args
                };
                let method = root.candidate(decl);
                let local = if exact {
                    merge_reference_inputs(bindings, candidate, site, actual, &method, &cx);
                    let Some(local) =
                        infer_jls18::infer_with(&method.type_params, &method.params, actual, &cx)
                    else {
                        continue;
                    };
                    local
                } else {
                    HashMap::new()
                };
                let ret =
                    infer_jls18::substitute(&root.apply(&decl.return_type, Some(decl)), &local);
                if root.is_raw()
                    && root
                        .shape()
                        .type_params
                        .iter()
                        .any(|p| mentions(&ret, param_name(p)))
                {
                    continue;
                }
                if let Some(inferred) = infer_jls18::infer_with(
                    &candidate.type_params,
                    std::slice::from_ref(&expected),
                    &[ret],
                    &cx,
                ) {
                    merge_reference_bindings(bindings, inferred, &expected, candidate, site);
                }
            }
        }
    }
    pub(super) fn check_conversions(
        &mut self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        candidate: &Candidate,
    ) {
        let db = self.db;
        let file = self.body.file(db);
        for (((arg, actual), formal), original) in site
            .args
            .iter()
            .zip(site.actual)
            .zip(&candidate.params)
            .zip(&method.declaration.params)
        {
            if let Ty::Named(_,args)=formal && args.iter().any(|a|matches!(a,Ty::Wildcard(Some((crate::ty::Bound::Extends,b))) if matches!(b.as_ref(),Ty::Wildcard(None|Some((crate::ty::Bound::Extends,_)))))) && !matches!(actual,Ty::Null|Ty::Error){
                self.report("type/incompatible-capture",format!("{actual} cannot be converted to a distinct capture of {formal}"),arg,Severity::Error);
            }
            if let (Ty::Named(_,params),Ty::Named(_,values),Ty::Named(_,declared))=(formal,actual,Ty::parse(&original.ty)) && params.iter().zip(values).zip(&declared).any(|((param,value),decl)|matches!(param,Ty::Wildcard(_))&&matches!(value,Ty::Wildcard(_))&&matches!(decl,Ty::Named(key,_)if method.owner.shape().type_params.iter().any(|p|param_name(p)==key))){
                self.report("type/incompatible-capture",format!("{actual} does not have the receiver's capture of {formal}"),arg,Severity::Error);
            }
            if let Ty::Named(n, _) = formal
                && method
                    .owner
                    .shape()
                    .type_params
                    .iter()
                    .any(|p| param_name(p) == original.ty)
                && method
                    .declaration
                    .type_params
                    .iter()
                    .any(|p| mentions(formal, param_name(p)))
                && let Ty::Named(other, _) = actual
                && n == other
                && !type_context(db, file, Some(self.class)).strict(actual, formal)
            {
                self.report(
                    "type/incompatible-bounds",
                    format!("{actual} is incompatible with receiver parameter {formal}"),
                    arg,
                    Severity::Error,
                );
            }
            if raw_conversion(actual, formal)
                && matches!(formal,Ty::Named(_,args) if args.iter().any(|a|!matches!(a,Ty::Wildcard(None)) && !matches!(a,Ty::Wildcard(Some((crate::ty::Bound::Extends,b))) if matches!(&**b,Ty::Named(n,_) if n=="Object" || n=="java.lang.Object"))))
                && let Ty::Named(n, _) = actual
                && let Some(root) = Owner::lookup(db, file, Some(self.class), actual)
                && !root.shape().type_params.is_empty()
            {
                self.report(
                    "type/unchecked-invocation",
                    format!("unchecked conversion from raw {n} to {formal}"),
                    arg,
                    Severity::Warning,
                );
            }
            if let Some(id) = method.owner.class()
                && let Ty::Named(n, _) = formal
                && let Some(owner) = scoped_class(db, id.file(db), Some(id), n)
                && jux_augment::class_members(db, owner)
                    .modifiers
                    .split_whitespace()
                    .any(|w| w == "private")
                && nest_host(db, owner) != nest_host(db, self.class)
                && arg.kind() == K::CallExpr
            {
                self.report(
                    "type/inaccessible-type",
                    format!("conversion requires access to private type {n}"),
                    arg,
                    Severity::Error,
                );
            }
        }
    }

    pub(super) fn record_throws(
        &mut self,
        site: &CallSite<'_>,
        method: &Method<'_>,
        bindings: &HashMap<String, Ty>,
    ) {
        let decl = method.declaration;
        if decl.throws.is_empty() {
            return;
        }
        let mut thrown = Vec::new();
        for exception in &decl.throws {
            let mut ty = method.owner.apply(exception, Some(decl));
            if let Some(variable) = decl.type_params.iter().find(|p| param_name(p) == exception) {
                let bound = variable
                    .split_once(" extends ")
                    .map_or("Object", |(_, b)| b);
                let mut unchecked = false;
                let mut inferred = None;
                for ((param, arg), actual) in decl.params.iter().zip(site.args).zip(site.actual) {
                    let formal = Ty::parse(&param.ty);
                    if !mentions(&formal, exception) {
                        continue;
                    }
                    if matches!(arg.kind(), K::LambdaExpr | K::MethodRefExpr) {
                        inferred = inferred.or_else(|| self.lambda_exception(arg));
                    } else {
                        unchecked |= raw_conversion(actual, &formal);
                        inferred =
                            inferred.or_else(|| self.project_exception(&formal, actual, exception));
                    }
                }
                if inferred.is_none()
                    && !unchecked
                    && let Some(value) = bindings.get(exception)
                    && value != &Ty::parse(bound)
                {
                    inferred = Some(value.clone());
                }
                if let Some(value) = inferred.filter(|ty| {
                    unchecked
                        || *ty != Ty::parse(bound)
                        || site.args.iter().any(|n| n.kind() != K::CallExpr)
                }) {
                    ty = value;
                } else if !unchecked
                    && !self.pre_java8()
                    && matches!(
                        bound.trim_start_matches("java.lang."),
                        "Exception" | "Throwable" | "Object"
                    )
                {
                    continue;
                } else {
                    ty = Ty::parse(bound);
                }
            } else {
                ty = infer_jls18::substitute(&ty, bindings);
            }
            thrown.push(ty.to_string());
        }
        if !thrown.is_empty() {
            self.result
                .invocation_throws
                .push((site.node.text_range(), thrown));
        }
    }

    fn project_exception(&self, formal: &Ty, actual: &Ty, variable: &str) -> Option<Ty> {
        let db = self.db;
        let file = self.body.file(db);
        let Ty::Named(n, params) = formal else {
            return None;
        };
        let index = params
            .iter()
            .position(|t| matches!(t,Ty::Named(k,_) if k==variable))?;
        let root = Owner::lookup(db, file, Some(self.class), actual)?;
        let hierarchy = Hierarchy::new(db, file, root);
        let projected = hierarchy
            .owners
            .iter()
            .find(|o| o.shape().name == n.rsplit('.').next().unwrap_or(n))?;
        let Ty::Named(_, args) = projected.projected() else {
            return None;
        };
        args.get(index).cloned()
    }

    fn lambda_exception(&self, node: &SyntaxNode) -> Option<Ty> {
        if node.kind() == K::MethodRefExpr {
            let text = name(node);
            let (_, selector) = text.split_once("::")?;
            let owner = jux_augment::class_members(self.db, self.class);
            return owner
                .methods
                .iter()
                .find(|m| m.name == selector)?
                .throws
                .first()
                .map(|s| Ty::parse(s));
        }
        node.descendants()
            .filter(|n| n.kind() == K::ThrowStmt)
            .find_map(|stmt| {
                if stmt
                    .ancestors()
                    .skip(1)
                    .take_while(|n| n.text_range() != node.text_range())
                    .any(|n| matches!(n.kind(), K::TryStmt | K::LambdaExpr | K::ClassBody))
                {
                    return None;
                }
                let expr = stmt.children().find(expression)?;
                let ty = expr.children().find(type_node)?;
                Some(Ty::parse(&name(&ty)))
            })
    }
}

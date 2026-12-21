//! Lexical bounds for inference variables and for the type variables of the caller.
use super::{
    Checker, Nullness, Value, expression,
    members::{self, Hierarchy, Owner, param_name},
    name, type_context, type_node,
};
use crate::{relation::Context, ty::Ty};
use jux_augment::class_members;
use jux_diagnostics::Severity;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

pub(super) fn capture_bound(
    db: &dyn jux_db::SourceDatabase,
    file: jux_db::SourceFile,
    scope: Option<jux_hir::ClassId>,
    ty: &Ty,
    index: usize,
) -> Option<Ty> {
    let owner = Owner::lookup(db, file, scope, ty)?;
    let parameter = owner.shape().type_params.get(index)?;
    let bound = parameter
        .split_once(" extends ")
        .map_or("java.lang.Object", |(_, bound)| bound);
    Some(owner.apply(bound.split('&').next().unwrap_or(bound), None))
}

fn common_argument_bound(
    db: &dyn jux_db::SourceDatabase,
    file: jux_db::SourceFile,
    scope: Option<jux_hir::ClassId>,
    a: &Ty,
    b: &Ty,
) -> Option<Ty> {
    let left = Hierarchy::new(db, file, Owner::lookup(db, file, scope, a)?);
    let right = Hierarchy::new(db, file, Owner::lookup(db, file, scope, b)?);
    let common = left.owners.iter().find_map(|owner| {
        if owner.is_binary_named("java.lang.Object") || !right.owners.iter().any(|r| owner.same(r))
        {
            return None;
        }
        let ty = owner.projected();
        matches!(&ty, Ty::Named(_, args) if args.is_empty()).then_some(ty)
    })?;
    let cx = type_context(db, file, scope);
    for owner in &left.owners {
        let Some(other) = right.owners.iter().find(|r| owner.same(r)) else {
            continue;
        };
        let (Ty::Named(name, args), Ty::Named(_, other_args)) =
            (owner.projected(), other.projected())
        else {
            continue;
        };
        if args.is_empty() || args.len() != other_args.len() {
            continue;
        }
        let erased_args = vec![Ty::Wildcard(None); args.len()];
        let recursive_upper = Ty::Named(
            format!("{common}&{}", Ty::Named(name.clone(), erased_args)),
            Vec::new(),
        );
        let mut merged = Vec::with_capacity(args.len());
        for (lhs, rhs) in args.into_iter().zip(other_args) {
            if lhs == rhs {
                merged.push(lhs);
            } else if cx.same_type(&lhs, a) && cx.same_type(&rhs, b) {
                merged.push(Ty::Wildcard(Some((
                    crate::ty::Bound::Extends,
                    Box::new(recursive_upper.clone()),
                ))));
            } else {
                merged.clear();
                break;
            }
        }
        if !merged.is_empty() {
            let generic = Ty::Named(name, merged);
            return Some(Ty::Named(format!("{common}&{generic}"), Vec::new()));
        }
    }
    Some(common)
}

impl<'db> Checker<'db> {
    pub(super) fn invocation_context(&self) -> Context<'db> {
        let db = self.db;
        let class = self.class;
        let file = self.body.file(db);
        let scope = Some(class);
        let shape = class_members(db, class);
        let method = jux_hir::lower_body_hir(db, self.body)
            .method
            .and_then(|i| shape.methods.get(i as usize));
        let parameters = method.map_or(&[][..], |m| m.type_params.as_slice());
        let declarations = jux_db::file_decl_shape(db, file);
        let variables = move |n: &str| {
            let mut enclosing = shape.parent;
            let outer = std::iter::from_fn(|| {
                let ty = declarations.types.get(enclosing? as usize)?;
                enclosing = ty.parent;
                Some(ty)
            });
            parameters
                .iter()
                .chain(&shape.type_params)
                .chain(outer.flat_map(|ty| &ty.type_params))
                .find(|p| param_name(p) == n)
                .map(|p| {
                    p.split_once(" extends ")
                        .map_or("Object", |(_, bound)| bound)
                })
        };
        let mut cx =
            if parameters.is_empty() && shape.type_params.is_empty() && shape.parent.is_none() {
                type_context(db, file, scope)
            } else {
                Context::new(
                    move |a, b| {
                        if let Some(bounds) = variables(a) {
                            return bounds.split('&').any(|p| {
                                let raw = super::raw_type(p);
                                raw == b || members::is_subtype(db, file, scope, raw, b)
                            });
                        }
                        members::is_subtype(db, file, scope, a, b)
                    },
                    move |n, args| members::functional(db, file, scope, n, args),
                )
                .with_functional_details(move |name, args| {
                    members::functional_details(db, file, scope, name, args)
                })
                .with_projection(move |actual, target| {
                    if let Ty::Named(n, args) = actual
                        && args.is_empty()
                        && let Some(upper) = variables(n)
                    {
                        return upper.split('&').find_map(|bound| {
                            let ty = Ty::parse(bound);
                            if super::raw_type(bound) == target {
                                Some(ty)
                            } else {
                                members::as_super(db, file, scope, &ty, target)
                            }
                        });
                    }
                    members::as_super(db, file, scope, actual, target)
                })
            };
        cx = cx
            .with_unbounded_variable(move |name| variables(name) == Some("Object"))
            .with_capture_bound(move |ty, index| capture_bound(db, file, scope, ty, index));
        if self.pre_java8() {
            cx.inference = crate::relation::Inference::Java7 {
                is_interface: Box::new(move |ty| {
                    Owner::lookup(db, file, scope, ty).is_some_and(|owner| owner.interface())
                }),
            };
        }
        cx.common_parent = Some(Box::new(move |a, b| {
            Self::common_parent(db, file, scope, a, b)
        }));
        cx
    }
    fn common_parent(
        db: &dyn jux_db::SourceDatabase,
        file: jux_db::SourceFile,
        scope: Option<jux_hir::ClassId>,
        a: &Ty,
        b: &Ty,
    ) -> Option<Ty> {
        let left = Hierarchy::new(db, file, Owner::lookup(db, file, scope, a)?);
        let right = Hierarchy::new(db, file, Owner::lookup(db, file, scope, b)?);
        let mut names = Vec::new();
        for l in &left.owners {
            if !l.is_binary_named("java.lang.Object")
                && let Some(r) = right.owners.iter().find(|r| l.same(r))
            {
                let mut projected = l.projected();
                if let (Ty::Named(_, args), Ty::Named(_, other)) = (&mut projected, r.projected()) {
                    for (lhs, rhs) in args.iter_mut().zip(other) {
                        if *lhs != rhs {
                            let common = common_argument_bound(db, file, scope, lhs, &rhs);
                            *lhs = Ty::Wildcard(
                                common.map(|bound| (crate::ty::Bound::Extends, Box::new(bound))),
                            );
                        }
                    }
                }
                names.push(projected);
            }
        }
        if names.len() > 1
            && names
                .iter()
                .all(|t| matches!(t,Ty::Named(_,args) if args.is_empty()))
        {
            Some(Ty::Named(
                names
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("&"),
                Vec::new(),
            ))
        } else {
            names.into_iter().next()
        }
    }

    pub(super) fn method_receiver_bound(&self, ty: &str, selector: &str) -> Option<String> {
        if ty.is_empty() || ty.contains(['.', '<', '[']) {
            return None;
        }
        let db = self.db;
        let class = class_members(db, self.class);
        let method = jux_hir::lower_body_hir(db, self.body)
            .method
            .and_then(|i| class.methods.get(i as usize));
        let decl = method
            .into_iter()
            .flat_map(|m| &m.type_params)
            .chain(&class.type_params)
            .find(|p| param_name(p) == ty)?;
        let upper = decl
            .split_once(" extends ")
            .map_or("Object", |(_, upper)| upper);
        let file = self.body.file(db);
        let bounds = upper.split('&');
        let selected = bounds.clone().find(|base| {
            Owner::lookup(db, file, Some(self.class), &Ty::parse(base))
                .is_some_and(|root| Hierarchy::new(db, file, root).has_method(selector))
        });
        selected
            .or_else(|| upper.split('&').next())
            .map(str::to_owned)
    }

    pub(super) fn enhanced_for(&mut self, node: &SyntaxNode) {
        let Some(source) = node.children().find(expression) else {
            return;
        };
        let Some(token) = node.child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let (collection, _) = self.expr(&source);
        let key = token.text();
        if !self.vars.contains_key(key) {
            for reference in source
                .descendants()
                .filter(|child| child.kind() == K::NameExpr && name(child) == key)
            {
                if self.expr(&reference).0.is_empty() {
                    self.report(
                        "type/unresolved-variable",
                        format!("{key} is not in scope in the iterable expression"),
                        &reference,
                        Severity::Error,
                    );
                }
            }
        }
        let element = match Ty::parse(&collection) {
            Ty::Array(component) => *component,
            actual => {
                let projected = self
                    .invocation_context()
                    .project(&actual, "Iterable")
                    .unwrap_or(actual);
                if let Ty::Named(_, args) = projected {
                    args.into_iter()
                        .next()
                        .map_or(Ty::Error, members::read_type)
                } else {
                    Ty::Error
                }
            }
        };
        let mut ty = node
            .children()
            .find(type_node)
            .map_or_else(String::new, |n| name(&n));
        if ty == "var" {
            ty = element.to_string();
        } else if element != Ty::Error {
            self.assignment(
                &element.to_string(),
                Nullness::Unspecified,
                &ty,
                false,
                &source,
            );
        }
        let old = self.vars.insert(
            key.to_owned(),
            Value {
                ty,
                nullness: Nullness::Unspecified,
                definitely_null: false,
                explicit_nullable: false,
                assigned: true,
                resource: false,
                closed: false,
                escaped: false,
                present: false,
                range: token.text_range(),
            },
        );
        if let Some(body) = node.children().last().filter(|n| n != &source) {
            self.statement(&body);
        }
        if let Some(previous) = old {
            self.vars.insert(key.to_owned(), previous);
        } else {
            self.vars.remove(key);
        }
    }
}

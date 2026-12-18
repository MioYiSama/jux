//! Checks that require declaration-site identities rather than type spellings.

use super::{
    Checker, expression,
    members::{Hierarchy, Owner, param_name},
    name, type_node,
};
use crate::ty::{Bound, Ty};
use jux_augment::class_members;
use jux_diagnostics::Severity;
use jux_hir::resolve_in_class;
use jux_syntax::{SyntaxKind as K, SyntaxNode};

fn reaches_class_parameter(
    method: &[String],
    class: &[String],
    source: &str,
    target: &str,
) -> bool {
    let mut pending = vec![(true, source)];
    let mut visited = Vec::new();
    while let Some((method_scope, variable)) = pending.pop() {
        if visited.contains(&(method_scope, variable)) {
            continue;
        }
        visited.push((method_scope, variable));
        if !method_scope && variable == target {
            return true;
        }
        let params = if method_scope { method } else { class };
        let Some(decl) = params.iter().find(|p| param_name(p) == variable) else {
            continue;
        };
        let Some((_, bounds)) = decl.split_once(" extends ") else {
            continue;
        };
        for bound in bounds.split('&').map(str::trim) {
            if method_scope && method.iter().any(|p| param_name(p) == bound) {
                pending.push((true, bound));
            } else if class.iter().any(|p| param_name(p) == bound) {
                pending.push((false, bound));
            }
        }
    }
    false
}

fn lexical_arguments_conflict(
    args: &[SyntaxNode],
    caller: &jux_stub::MethodDeclShape,
    shape: &jux_stub::TypeDeclShape,
    method: &jux_stub::MethodDeclShape,
    shadowed_string: bool,
) -> bool {
    args.iter().zip(&method.params).any(|(arg, formal)| {
        let target = formal.ty.trim();
        if shadowed_string
            && target == "String"
            && arg.kind() == K::LiteralExpr
            && arg
                .first_token()
                .is_some_and(|t| matches!(t.kind(), K::StringLiteral | K::TextBlockLiteral))
        {
            return true;
        }
        if arg.kind() != K::NameExpr
            || !shape.type_params.iter().any(|p| param_name(p) == target)
            || method.type_params.iter().any(|p| param_name(p) == target)
        {
            return false;
        }
        let actual_name = name(arg);
        let Some(actual) = caller.params.iter().find(|p| p.name == actual_name) else {
            return false;
        };
        let source = actual.ty.trim();
        caller.type_params.iter().any(|p| param_name(p) == source)
            && !reaches_class_parameter(&caller.type_params, &shape.type_params, source, target)
    })
}

impl Checker<'_> {
    pub(super) fn check_lexical_types(&mut self, root: &SyntaxNode) {
        self.check_enclosing_field_initializer(root);
        let db = self.db;
        let shape = class_members(db, self.class);
        let hir = jux_hir::lower_body_hir(db, self.body);
        let Some(caller) = hir.method.and_then(|i| shape.methods.get(i as usize)) else {
            return;
        };
        self.check_lexical_calls(root, caller, shape);
        self.check_captured_member_returns(root);
        self.check_enclosing_field_locals(root);
    }

    fn check_lexical_calls(
        &mut self,
        root: &SyntaxNode,
        caller: &jux_stub::MethodDeclShape,
        shape: &jux_stub::TypeDeclShape,
    ) {
        let db = self.db;
        let file = self.body.file(db);
        let class = self.class;
        let shadowed_string = resolve_in_class(db, self.class, "String").is_some_and(|id| {
            let source = jux_db::file_decl_shape(db, id.file(db));
            source.package.as_deref() != Some("java.lang")
                || source.types[id.index(db) as usize].parent.is_some()
        });
        let type_variables = !caller.type_params.is_empty() && !shape.type_params.is_empty();
        if !shadowed_string && !type_variables {
            return;
        }
        let mut hierarchy = None;
        for call in root.descendants().filter(|n| n.kind() == K::CallExpr) {
            if call
                .ancestors()
                .take_while(|n| n != root)
                .any(|n| matches!(n.kind(), K::ClassBody | K::ClassDecl | K::InterfaceDecl))
            {
                continue;
            }
            let Some(selection) = call
                .children()
                .find(expression)
                .filter(|n| n.kind() == K::NameExpr)
            else {
                continue;
            };
            let selector = name(&selection);
            let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
                continue;
            };
            let args: Vec<_> = args.children().filter(expression).collect();
            if !args.iter().any(|arg| {
                (type_variables && arg.kind() == K::NameExpr)
                    || (shadowed_string && arg.kind() == K::LiteralExpr)
            }) {
                continue;
            }
            let tree =
                hierarchy.get_or_insert_with(|| Hierarchy::new(db, file, Owner::source(db, class)));
            if !tree.complete {
                continue;
            }
            let (methods, _) = tree.methods(db, Some(&selector), false);
            let mut applicable = methods.iter().filter(|m| {
                m.declaration.params.len() == args.len()
                    || m.declaration
                        .params
                        .last()
                        .is_some_and(|p| p.varargs && args.len() + 1 >= m.declaration.params.len())
            });
            let Some(method) = applicable.next() else {
                continue;
            };
            if applicable.next().is_some()
                || method.owner.class() != Some(self.class)
                || method.declaration.params.iter().any(|p| p.varargs)
            {
                continue;
            }
            if lexical_arguments_conflict(&args, caller, shape, method.declaration, shadowed_string)
            {
                self.report(
                    "type/no-applicable-overload",
                    format!("no applicable overload for {selector}"),
                    &call,
                    Severity::Error,
                );
            }
        }
    }

    fn check_enclosing_field_locals(&mut self, root: &SyntaxNode) {
        let db = self.db;
        let shape = class_members(db, self.class);
        let hir = jux_hir::lower_body_hir(db, self.body);
        let Some(method) = hir.method.and_then(|i| shape.methods.get(i as usize)) else {
            return;
        };
        for local in root
            .descendants()
            .filter(|n| n.kind() == K::LocalVarDeclStmt)
        {
            let Some(target) = local.children().find(type_node).map(|n| name(&n)) else {
                continue;
            };
            if !matches!(&Ty::parse(&target), Ty::Named(n, _) if n == &shape.name) {
                continue;
            }
            for decl in local.children().filter(|n| n.kind() == K::VarDeclarator) {
                let Some(value) = decl.children().find(|n| n.kind() == K::NameExpr) else {
                    continue;
                };
                let key = name(&value);
                if method.params.iter().any(|p| p.name == key)
                    || method.type_params.iter().any(|p| {
                        shape
                            .type_params
                            .iter()
                            .any(|q| param_name(p) == param_name(q))
                    })
                {
                    continue;
                }
                let Some(field) = shape.fields.iter().find(|f| f.name == key) else {
                    continue;
                };
                if !shape
                    .type_params
                    .iter()
                    .any(|p| param_name(p) == field.ty.trim() && !p.contains(" extends "))
                {
                    continue;
                }
                if root.descendants().any(|n| {
                    matches!(n.kind(), K::VarDeclarator | K::Param)
                        && n.text_range().start() < value.text_range().start()
                        && n.child_tokens()
                            .any(|t| t.kind() == K::Ident && t.text() == key)
                }) {
                    continue;
                }
                if self.anonymous_uses_enclosing_field(root, &value, &key) {
                    self.report(
                        "type/incompatible-assignment",
                        "an enclosing type variable cannot be converted to its enclosing class",
                        &value,
                        Severity::Error,
                    );
                }
            }
        }
    }

    fn anonymous_uses_enclosing_field(
        &self,
        root: &SyntaxNode,
        value: &SyntaxNode,
        key: &str,
    ) -> bool {
        let db = self.db;
        let file = self.body.file(db);
        let mut anonymous = false;
        for ancestor in value.ancestors().take_while(|n| n != root) {
            if matches!(
                ancestor.kind(),
                K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
            ) {
                return false;
            }
            if ancestor.kind() != K::ClassBody {
                continue;
            }
            anonymous = true;
            if ancestor
                .children()
                .filter(|n| n.kind() == K::FieldDecl)
                .any(|field| {
                    field.children().any(|n| {
                        n.kind() == K::VarDeclarator
                            && n.child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == key)
                    })
                })
            {
                return false;
            }
            let Some(creation) = ancestor.parent().filter(|n| n.kind() == K::NewExpr) else {
                return false;
            };
            let Some(ty) = creation.children().find(type_node) else {
                return false;
            };
            let Some(owner) = Owner::lookup(db, file, Some(self.class), &Ty::parse(&name(&ty)))
            else {
                return false;
            };
            let tree = Hierarchy::new(db, file, owner);
            if !tree.complete
                || tree.owners.iter().any(|owner| {
                    owner.shape().fields.iter().any(|f| {
                        f.name == key && !f.modifiers.split_whitespace().any(|m| m == "private")
                    })
                })
            {
                return false;
            }
        }
        anonymous
    }

    fn check_enclosing_field_initializer(&mut self, root: &SyntaxNode) {
        if root.kind() != K::NameExpr {
            return;
        }
        let db = self.db;
        let file = self.body.file(db);
        let current = class_members(db, self.class);
        let Some(initialized) = current
            .fields
            .iter()
            .find(|f| f.body == Some(self.body.index(db)))
        else {
            return;
        };
        let field_name = name(root);
        let tree = Hierarchy::new(db, file, Owner::source(db, self.class));
        if !tree.complete
            || tree.owners.iter().enumerate().any(|(i, owner)| {
                owner.shape().fields.iter().any(|f| {
                    f.name == field_name
                        && (i == 0 || !f.modifiers.split_whitespace().any(|m| m == "private"))
                })
            })
        {
            return;
        }
        let shape = jux_db::file_decl_shape(db, file);
        let mut parent = current.parent;
        while let Some(index) = parent {
            let outer = &shape.types[index as usize];
            if let Some(field) = outer.fields.iter().find(|f| f.name == field_name) {
                let variable = field.ty.trim();
                let unbounded = outer
                    .type_params
                    .iter()
                    .any(|p| param_name(p) == variable && !p.contains(" extends "));
                let target_is_outer =
                    matches!(&Ty::parse(&initialized.ty), Ty::Named(n, _) if n == &outer.name);
                if unbounded && target_is_outer {
                    self.report("type/incompatible-assignment", "an unbounded enclosing type variable cannot be converted to the enclosing class", root, Severity::Error);
                }
                return;
            }
            parent = outer.parent;
        }
    }

    fn captured_member_return(
        &self,
        call: &SyntaxNode,
        caller: &jux_stub::MethodDeclShape,
        shape: &jux_stub::TypeDeclShape,
        index: usize,
        target: &str,
    ) -> bool {
        if call
            .children()
            .find(|n| n.kind() == K::ArgList)
            .is_none_or(|args| args.children().any(|n| expression(&n)))
        {
            return false;
        }
        let Some(selection) = call
            .children()
            .find(expression)
            .filter(|n| n.kind() == K::FieldAccessExpr)
        else {
            return false;
        };
        let Some(receiver) = selection.children().find(|n| n.kind() == K::NameExpr) else {
            return false;
        };
        let Some(selector) = selection.child_tokens().find(|t| t.kind() == K::Ident) else {
            return false;
        };
        let receiver_name = name(&receiver);
        let Some(param) = caller.params.iter().find(|p| p.name == receiver_name) else {
            return false;
        };
        let Some((outer, inner)) = param.ty.split_once(">.") else {
            return false;
        };
        let Ty::Named(outer_name, args) = Ty::parse(&format!("{outer}>")) else {
            return false;
        };
        if outer_name != shape.name
            || !matches!(
                args.get(index),
                Some(Ty::Wildcard(None | Some((Bound::Super, _))))
            )
        {
            return false;
        }
        let db = self.db;
        let Some(member) = resolve_in_class(db, self.class, inner.trim()) else {
            return false;
        };
        let member_shape = class_members(db, member);
        if member_shape.parent != Some(self.class.index(db))
            || member.file(db) != self.class.file(db)
            || member_shape
                .modifiers
                .split_whitespace()
                .any(|m| m == "static")
            || member_shape
                .type_params
                .iter()
                .any(|p| param_name(p) == target)
        {
            return false;
        }
        let mut methods = member_shape
            .methods
            .iter()
            .filter(|m| m.name == selector.text() && m.params.is_empty());
        let Some(method) = methods.next() else {
            return false;
        };
        methods.next().is_none()
            && method.return_type.trim() == target
            && !method.type_params.iter().any(|p| param_name(p) == target)
    }

    fn check_captured_member_returns(&mut self, root: &SyntaxNode) {
        let db = self.db;
        let shape = class_members(db, self.class);
        let hir = jux_hir::lower_body_hir(db, self.body);
        let Some(caller) = hir.method.and_then(|i| shape.methods.get(i as usize)) else {
            return;
        };
        for local in root
            .descendants()
            .filter(|n| n.kind() == K::LocalVarDeclStmt)
        {
            if local
                .ancestors()
                .take_while(|n| n != root)
                .any(|n| matches!(n.kind(), K::ClassBody | K::ClassDecl | K::InterfaceDecl))
            {
                continue;
            }
            let Some(target) = local.children().find(type_node).map(|n| name(&n)) else {
                continue;
            };
            let Some(index) = shape
                .type_params
                .iter()
                .position(|p| param_name(p) == target)
            else {
                continue;
            };
            if caller.type_params.iter().any(|p| param_name(p) == target) {
                continue;
            }
            for decl in local.children().filter(|n| n.kind() == K::VarDeclarator) {
                let Some(call) = decl.children().find(|n| n.kind() == K::CallExpr) else {
                    continue;
                };
                if !self.captured_member_return(&call, caller, shape, index, &target) {
                    continue;
                }
                self.report(
                    "type/incompatible-assignment",
                    "a captured enclosing type argument is not the enclosing type variable",
                    &call,
                    Severity::Error,
                );
            }
        }
    }
}

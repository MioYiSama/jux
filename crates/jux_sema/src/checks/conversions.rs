//! Checks conversions whose source and target types are known from body inference.

pub(super) mod relations;

pub(super) fn conflicting_returns(
    db: &dyn jux_db::SourceDatabase,
    class: ClassId,
    derived: &str,
    base: &str,
) -> bool {
    let relation = Relations::new(db, class, None);
    relation
        .capture_project(derived, base)
        .is_some_and(|projected| relation.incompatible_assignment(&projected, base))
}

use super::Check;
use crate::absolute;
use jux_augment::class_members;
use jux_db::file_source_map;
use jux_hir::{BodyId, ClassId, Symbol, lower_body_hir};
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use relations::Relations;
use std::borrow::Cow;

fn unannotated(text: &str) -> Cow<'_, str> {
    if !text.contains('@') {
        return Cow::Borrowed(text.trim());
    }
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '@' {
            result.push(ch);
            continue;
        }
        while chars
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || matches!(*c, '_' | '$' | '.'))
        {
            chars.next();
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() == Some(&'(') {
            let mut depth = 0;
            let mut quote = None;
            let mut escaped = false;
            for c in chars.by_ref() {
                if let Some(delimiter) = quote {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == delimiter {
                        quote = None;
                    }
                } else if matches!(c, '\'' | '"') {
                    quote = Some(c);
                } else if c == '(' {
                    depth += 1;
                } else if c == ')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        }
    }
    Cow::Owned(result.replace(" [", "["))
}

fn primitive(name: &str) -> bool {
    matches!(
        name,
        "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
    )
}

fn wrapper(name: &str) -> Option<&'static str> {
    match name.strip_prefix("java.lang.").unwrap_or(name) {
        "Boolean" => Some("boolean"),
        "Byte" => Some("byte"),
        "Short" => Some("short"),
        "Character" => Some("char"),
        "Integer" => Some("int"),
        "Long" => Some("long"),
        "Float" => Some("float"),
        "Double" => Some("double"),
        _ => None,
    }
}

fn boxed_primitive(name: &str) -> Option<&'static str> {
    match name {
        "boolean" => Some("Boolean"),
        "byte" => Some("Byte"),
        "short" => Some("Short"),
        "char" => Some("Character"),
        "int" => Some("Integer"),
        "long" => Some("Long"),
        "float" => Some("Float"),
        "double" => Some("Double"),
        _ => None,
    }
}

fn final_builtin(name: &str) -> bool {
    wrapper(name).is_some() || matches!(name, "String" | "java.lang.String")
}

fn known_subtype(from: &str, to: &str) -> Option<bool> {
    let from = from.strip_prefix("java.lang.").unwrap_or(from);
    let to = to.strip_prefix("java.lang.").unwrap_or(to);
    if from == to || to == "Object" {
        return Some(true);
    }
    if to == "Number"
        && matches!(
            from,
            "Byte" | "Short" | "Integer" | "Long" | "Float" | "Double"
        )
    {
        return Some(true);
    }
    if (final_builtin(from) || from == "Number") && (final_builtin(to) || to == "Number") {
        return Some(false);
    }
    None
}

// Return true only when conversion is impossible regardless of unresolved hierarchy.
fn disjoint(from: &str, to: &str) -> bool {
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() || to.is_empty() || from == to {
        return false;
    }
    if from == "null" {
        return primitive(to);
    }
    match (from.strip_suffix("[]"), to.strip_suffix("[]")) {
        (Some(a), Some(b)) => {
            if primitive(a) || primitive(b) {
                return a != b;
            }
            return disjoint(a, b);
        }
        (Some(_), None) => return primitive(to) || final_builtin(to),
        (None, Some(_)) => return primitive(from) || final_builtin(from),
        (None, None) => {}
    }
    match (primitive(from), primitive(to)) {
        (true, true) => (from == "boolean") != (to == "boolean"),
        (true, false) => wrapper(to).map_or(final_builtin(to), |p| p != from),
        (false, true) => wrapper(from).map_or(final_builtin(from), |p| {
            (p == "boolean") != (to == "boolean")
        }),
        (false, false) => {
            known_subtype(from, to) == Some(false) && known_subtype(to, from) == Some(false)
        }
    }
}

fn incomparable(a: &str, b: &str) -> bool {
    if a == "null" || b == "null" {
        return primitive(if a == "null" { b } else { a });
    }
    if primitive(a)
        && let Some(unboxed) = wrapper(b)
    {
        return (a == "boolean") != (unboxed == "boolean");
    }
    if primitive(b)
        && let Some(unboxed) = wrapper(a)
    {
        return (b == "boolean") != (unboxed == "boolean");
    }
    disjoint(a, b)
}

fn expr_type<'a>(facts: &'a jux_types::BodyInferenceResult, node: &SyntaxNode) -> Option<&'a str> {
    facts
        .expr_types
        .iter()
        .find(|(range, _, _)| *range == node.text_range())
        .map(|(_, ty, _)| ty.as_str())
}

fn type_node(node: &SyntaxNode) -> bool {
    matches!(node.kind(), K::PrimitiveType | K::ClassType | K::ArrayType)
}

fn ambiguous_member_variable(
    expr: &SyntaxNode,
    ty: &str,
    facts: &jux_types::BodyInferenceResult,
    db: &dyn jux_db::SourceDatabase,
    scope: ClassId,
) -> bool {
    if expr.kind() != K::CallExpr {
        return false;
    }
    let Some((_, id)) = facts
        .resolved_calls
        .iter()
        .find(|(range, _)| *range == expr.text_range())
    else {
        return false;
    };
    let owner = id.class(db);
    if owner == scope {
        return false;
    }
    let shape = class_members(db, owner);
    shape
        .type_params
        .iter()
        .any(|p| p.split_whitespace().next() == Some(ty.trim()))
        && shape
            .methods
            .get(id.index(db) as usize)
            .is_some_and(|m| m.return_type.trim() == ty.trim())
}

fn target_typed_generic_call(
    expr: &SyntaxNode,
    facts: &jux_types::BodyInferenceResult,
    db: &dyn jux_db::SourceDatabase,
) -> bool {
    if expr.kind() != K::CallExpr {
        return false;
    }
    let Some((_, id)) = facts
        .resolved_calls
        .iter()
        .find(|(range, _)| *range == expr.text_range())
    else {
        return false;
    };
    let Some(method) = class_members(db, id.class(db))
        .methods
        .get(id.index(db) as usize)
    else {
        return false;
    };
    method.type_params.iter().any(|parameter| {
        let name = parameter.split_whitespace().next().unwrap_or(parameter);
        method
            .return_type
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
            .any(|part| part == name)
    })
}

fn captured_call(
    expr: &SyntaxNode,
    facts: &jux_types::BodyInferenceResult,
    relations: &Relations<'_>,
) -> Option<String> {
    if expr.kind() != K::CallExpr {
        return None;
    }
    let callee = expr.children().next()?;
    let (receiver, name) = if callee.kind() == K::FieldAccessExpr {
        (
            callee.children().next()?,
            callee
                .child_tokens()
                .filter(|t| t.kind() == K::Ident)
                .last()?,
        )
    } else {
        (callee, expr.child_tokens().find(|t| t.kind() == K::Ident)?)
    };
    relations.captured_enclosing_return(expr_type(facts, &receiver)?, name.text())
}

fn caught_get_class(expr: &SyntaxNode, relations: &Relations<'_>) -> Option<String> {
    if expr.kind() != K::CallExpr {
        return None;
    }
    let callee = expr.children().next()?;
    let (receiver, name) = if callee.kind() == K::FieldAccessExpr {
        (
            callee.children().next()?,
            callee
                .child_tokens()
                .filter(|t| t.kind() == K::Ident)
                .last()?,
        )
    } else {
        (callee, expr.child_tokens().find(|t| t.kind() == K::Ident)?)
    };
    if name.text() != "getClass" || receiver.kind() != K::NameExpr {
        return None;
    }
    let name = receiver.first_token()?;
    for clause in receiver.ancestors().filter(|n| n.kind() == K::CatchClause) {
        let param = clause.children().find(|n| n.kind() == K::CatchParam)?;
        if !param
            .child_tokens()
            .any(|t| t.kind() == K::Ident && t.text() == name.text())
        {
            continue;
        }
        let types: Vec<String> = param
            .descendants()
            .filter(|n| n.kind() == K::ClassType)
            .map(|n| n.to_full_string().trim().to_owned())
            .collect();
        if types.len() < 2 {
            return None;
        }
        return relations
            .common_superclass(&types)
            .map(|ty| format!("Class<? extends {ty}>"));
    }
    None
}

fn union_disjoint(operand: &SyntaxNode, target: &str, relations: &Relations<'_>) -> bool {
    if operand.kind() != K::NameExpr {
        return false;
    }
    let Some(name) = operand.first_token() else {
        return false;
    };
    for clause in operand.ancestors().filter(|n| n.kind() == K::CatchClause) {
        let Some(param) = clause.children().find(|n| n.kind() == K::CatchParam) else {
            continue;
        };
        if !param
            .child_tokens()
            .any(|t| t.kind() == K::Ident && t.text() == name.text())
        {
            continue;
        }
        let types: Vec<_> = param
            .descendants()
            .filter(|n| n.kind() == K::ClassType)
            .collect();
        return types.len() > 1
            && types
                .iter()
                .all(|ty| relations.disjoint(&ty.to_full_string(), target));
    }
    false
}

impl Check<'_> {
    fn conversion_assignment(
        &mut self,
        expr: &SyntaxNode,
        target: &str,
        facts: &jux_types::BodyInferenceResult,
        relations: &Relations<'_>,
        base: jux_base::Utf8Offset,
    ) {
        if target_typed_generic_call(expr, facts, self.db) {
            return;
        }
        let Some(inferred) = expr_type(facts, expr) else {
            return;
        };
        let captured =
            captured_call(expr, facts, relations).or_else(|| caught_get_class(expr, relations));
        let from = unannotated(captured.as_deref().unwrap_or(inferred));
        let target = unannotated(target);
        if relations.incompatible_assignment(&from, &target)
            && !facts
                .diagnostics
                .iter()
                .any(|d| d.code == "type/incompatible-assignment" && d.range == expr.text_range())
        {
            self.emit(
                "type/incompatible-assignment",
                format!("cannot assign {from} to {target}"),
                absolute(expr.text_range(), base),
            );
        }
    }

    fn captured_field_assignment(
        &self,
        left: &SyntaxNode,
        right: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        relations: &Relations<'_>,
    ) -> bool {
        let Some(receiver) = left.children().next() else {
            return false;
        };
        let Some(from) = expr_type(facts, right) else {
            return false;
        };
        if let Some((_, Symbol::Field(field))) = facts
            .resolved_symbols
            .iter()
            .find(|(range, _)| *range == left.text_range())
        {
            let owner = field.class(self.db);
            let Some(declaration) = class_members(self.db, owner)
                .fields
                .get(field.index(self.db) as usize)
            else {
                return false;
            };
            let Some(receiver_ty) = expr_type(facts, &receiver) else {
                return false;
            };
            return relations.captured_field_conflict(owner, &declaration.ty, receiver_ty, from);
        }
        let Some((_, Symbol::Field(field))) = facts
            .resolved_symbols
            .iter()
            .find(|(range, _)| *range == receiver.text_range())
        else {
            return false;
        };
        let owner = field.class(self.db);
        let Some(declaration) = class_members(self.db, owner)
            .fields
            .get(field.index(self.db) as usize)
        else {
            return false;
        };
        let Some(base_expr) = receiver.children().next() else {
            return false;
        };
        let Some(base_ty) = expr_type(facts, &base_expr) else {
            return false;
        };
        let Some(bound) = relations.captured_field_bound(owner, &declaration.ty, base_ty) else {
            return false;
        };
        let Some(name) = left.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return false;
        };
        relations.unresolved_captured_field_conflict(&bound, name.text(), from)
    }

    fn conversion_instanceof(
        &mut self,
        node: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        relations: &Relations<'_>,
        base: jux_base::Utf8Offset,
    ) {
        let mut children = node.children();
        let (Some(operand), Some(target)) = (children.next(), children.next()) else {
            return;
        };
        let ty = if matches!(target.kind(), K::TypePattern | K::RecordPattern) {
            target.children().find(type_node)
        } else {
            Some(target)
        };
        let Some(ty) = ty else { return };
        let text = ty.to_full_string();
        let ty = unannotated(&text);
        let variable = relations.is_variable(&ty);
        let non_reifiable = variable
            || relations::segments(&ty)
                .iter()
                .any(|(_, args)| args.iter().any(|a| *a != "?"));
        if !non_reifiable {
            return;
        }
        let level = self
            .file
            .view(self.db)
            .config(self.db)
            .source_level
            .feature();
        let source = expr_type(facts, &operand).unwrap_or_default();
        let source = unannotated(source);
        let unsafe_test = if variable {
            !source.is_empty() && source.trim() != ty.trim()
        } else {
            relations.unchecked(&source, &ty)
        };
        if level < 16 || unsafe_test {
            self.emit(
                "type/unchecked-instanceof",
                "the type test requires an unchecked conversion",
                absolute(operand.text_range(), base),
            );
        }
    }

    fn intersection_cast(
        &mut self,
        node: &SyntaxNode,
        file_root: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        relations: &Relations<'_>,
        base: jux_base::Utf8Offset,
    ) {
        let Some(intersection) = node.children().find(|n| n.kind() == K::IntersectionType) else {
            return;
        };
        let Some(operand) = node.children().find(|n| n.kind() != K::IntersectionType) else {
            return;
        };
        if !matches!(operand.kind(), K::MethodRefExpr | K::LambdaExpr) {
            if let Some(source) = expr_type(facts, &operand)
                && intersection.children().filter(type_node).any(|ty| {
                    relations.unchecked(&unannotated(source), &unannotated(&ty.to_full_string()))
                })
                && !self.body_suppressed(node, file_root, base, "unchecked")
            {
                self.lint(
                    "unchecked",
                    "type/unchecked-cast",
                    "unchecked cast to an intersection type",
                    absolute(operand.text_range(), base),
                );
            }
            return;
        }
        if intersection.children().filter(type_node).any(|ty| {
            let text = ty.to_full_string();
            let name = unannotated(&text);
            relations.non_interface_component(&name) || relations.invalid_function_ground(&name)
        }) {
            self.emit(
                "type/invalid-functional-ground",
                "functional expression requires an intersection of valid interface types",
                absolute(operand.text_range(), base),
            );
        }
    }

    fn ground_call(
        &mut self,
        call: &SyntaxNode,
        owner: ClassId,
        method_return: Option<&str>,
        field_type: Option<&str>,
        relations: &Relations<'_>,
        base: jux_base::Utf8Offset,
    ) {
        let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        if !args.children().any(|n| n.kind() == K::LambdaExpr) {
            return;
        }
        let Some(callee) = call.children().find(|n| n.kind() != K::ArgList) else {
            return;
        };
        if callee.kind() != K::NameExpr {
            return;
        }
        let name_text = callee.to_full_string();
        let name = name_text.trim();
        let count = args.children().count();
        let db = self.db;
        let shape = class_members(db, owner);
        let mut candidates = shape
            .methods
            .iter()
            .filter(|m| m.name == name && m.params.len() == count);
        let Some(method) = candidates.next() else {
            return;
        };
        if candidates.next().is_some() {
            return;
        }
        let expected = call
            .parent()
            .and_then(|p| match p.kind() {
                K::VarDeclarator => p
                    .parent()?
                    .children()
                    .find(type_node)
                    .map(|n| n.to_full_string()),
                K::ReturnStmt => method_return.map(str::to_owned),
                _ => None,
            })
            .or_else(|| {
                if call.parent().is_none() {
                    field_type.map(str::to_owned)
                } else {
                    None
                }
            });
        for (index, arg) in args.children().enumerate() {
            if arg.kind() != K::LambdaExpr {
                continue;
            }
            if method
                .params
                .get(index)
                .is_some_and(|param| relations.invalid_function_ground(&unannotated(&param.ty)))
            {
                self.emit(
                    "type/invalid-functional-ground",
                    "functional interface ground type violates its type parameter bounds",
                    absolute(call.text_range(), base),
                );
                return;
            }
            let Some(expected) = expected.as_deref() else {
                continue;
            };
            for creation in arg.descendants().filter(|n| {
                n.kind() == K::NewExpr
                    && n.parent()
                        .is_some_and(|p| matches!(p.kind(), K::LambdaExpr | K::ReturnStmt))
                    && n.ancestors()
                        .find(|a| a.kind() == K::LambdaExpr)
                        .is_some_and(|a| a == arg)
            }) {
                let Some(ty) = creation.children().find(type_node) else {
                    continue;
                };
                if relations.invalid_diamond_result(
                    method,
                    index,
                    expected,
                    &unannotated(&ty.to_full_string()),
                ) {
                    self.emit(
                        "type/incompatible-diamond-bound",
                        "inferred diamond type does not satisfy its bound",
                        absolute(creation.text_range(), base),
                    );
                }
            }
        }
    }

    fn conversion_context(
        &mut self,
        node: &SyntaxNode,
        file_root: &SyntaxNode,
        method_return: Option<&str>,
        facts: &jux_types::BodyInferenceResult,
        relations: &Relations<'_>,
        base: jux_base::Utf8Offset,
    ) {
        match node.kind() {
            K::CastExpr => self.intersection_cast(node, file_root, facts, relations, base),
            K::InstanceofExpr => self.conversion_instanceof(node, facts, relations, base),
            K::VarDeclarator => {
                if node.children().any(|n| n.kind() == K::ArrayDim) {
                    return;
                }
                let Some(holder) = node.parent() else { return };
                let Some(target) = holder.children().find(type_node) else {
                    return;
                };
                let Some(expr) = node.children().find(|n| expr_type(facts, n).is_some()) else {
                    return;
                };
                self.conversion_assignment(&expr, &target.to_full_string(), facts, relations, base);
            }
            K::ReturnStmt => {
                let scope = node
                    .ancestors()
                    .find(|n| matches!(n.kind(), K::LambdaExpr | K::MethodDecl));
                if scope.as_ref().is_some_and(|n| n.kind() == K::LambdaExpr) {
                    return;
                }
                let nested = scope
                    .and_then(|m| m.children().find(type_node))
                    .map(|ty| ty.to_full_string());
                let Some(target) = nested.as_deref().or(method_return) else {
                    return;
                };
                let Some(expr) = node.children().find(|n| expr_type(facts, n).is_some()) else {
                    return;
                };
                self.conversion_assignment(&expr, target, facts, relations, base);
            }
            K::AssignExpr => {
                if !node.child_tokens().any(|t| t.kind() == K::Eq) {
                    return;
                }
                let mut children = node.children();
                let (Some(left), Some(right)) = (children.next(), children.next()) else {
                    return;
                };
                if self.captured_field_assignment(&left, &right, facts, relations)
                    && !facts.diagnostics.iter().any(|d| {
                        d.code == "type/incompatible-assignment" && d.range == right.text_range()
                    })
                {
                    self.emit(
                        "type/incompatible-assignment",
                        "cannot assign a concrete type to a captured field type",
                        absolute(right.text_range(), base),
                    );
                } else if let Some(target) = expr_type(facts, &left) {
                    self.conversion_assignment(&right, target, facts, relations, base);
                }
            }
            _ => {}
        }
    }

    pub(super) fn conversions(&mut self, file_root: &SyntaxNode) {
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for (index, anchor) in map.body_anchors.iter().enumerate() {
            let body = BodyId::new(
                db,
                file,
                u32::try_from(index).expect("body count is bounded by file size"),
            );
            let root = &lower_body_hir(db, body).root;
            let facts = jux_types::infer_body(db, body);
            let base = anchor.base;
            let owner = ClassId::new(db, file, anchor.owner);
            let relations = Relations::new(db, owner, anchor.method);
            let method_return = anchor
                .method
                .and_then(|i| class_members(db, owner).methods.get(i as usize))
                .map(|m| m.return_type.as_str());
            let field_type = anchor
                .field
                .and_then(|i| class_members(db, owner).fields.get(i as usize))
                .map(|f| f.ty.as_str());
            for node in root.descendants() {
                if node.kind() == K::CallExpr {
                    self.ground_call(&node, owner, method_return, field_type, &relations, base);
                }
                self.conversion_context(&node, file_root, method_return, facts, &relations, base);
                if node.kind() == K::CastExpr {
                    let Some(target) = node.children().find(type_node) else {
                        continue;
                    };
                    let Some(operand) = node.children().find(|n| !type_node(n)) else {
                        continue;
                    };
                    let Some(from) = expr_type(facts, &operand) else {
                        continue;
                    };
                    let target_text = target.to_full_string();
                    let to = unannotated(&target_text);
                    let from = unannotated(from);
                    let ambiguous = ambiguous_member_variable(&operand, &from, facts, db, owner);
                    let impossible_unboxing = !primitive(&from)
                        && wrapper(&from).is_none()
                        && boxed_primitive(&to).is_some_and(|boxed| {
                            disjoint(&from, boxed) || relations.disjoint(&from, boxed)
                        });
                    if !ambiguous
                        && (disjoint(&from, &to)
                            || relations.disjoint(&from, &to)
                            || impossible_unboxing
                            || union_disjoint(&operand, &to, &relations))
                    {
                        self.emit(
                            "type/inconvertible-cast",
                            format!("cannot cast {from} to {}", to.trim()),
                            absolute(operand.text_range(), base),
                        );
                    } else if relations.unchecked(&from, &to)
                        && !self.body_suppressed(&node, file_root, base, "unchecked")
                    {
                        self.lint(
                            "unchecked",
                            "type/unchecked-cast",
                            format!("unchecked cast from {from} to {}", to.trim()),
                            absolute(operand.text_range(), base),
                        );
                    }
                } else if node.kind() == K::BinaryExpr
                    && node
                        .child_tokens()
                        .any(|t| matches!(t.kind(), K::EqEq | K::BangEq))
                {
                    let mut operands = node.children();
                    let (Some(left), Some(right)) = (operands.next(), operands.next()) else {
                        continue;
                    };
                    let (Some(a), Some(b)) = (expr_type(facts, &left), expr_type(facts, &right))
                    else {
                        continue;
                    };
                    if incomparable(a, b)
                        || (!primitive(a) && !primitive(b) && relations.disjoint(a, b))
                    {
                        self.emit(
                            "type/incomparable-types",
                            format!("incomparable types {a} and {b}"),
                            absolute(node.text_range(), base),
                        );
                    }
                }
            }
        }
    }
}

//! Checks varargs declarations and unchecked conversions in method bodies.

use super::{Check, generics::parameter_in_scope, simple};
use crate::absolute;
use jux_augment::class_members;
use jux_db::{file_decl_shape, file_source_map};
use jux_hir::{
    BodyId, ClassId, MethodId, Symbol, binary_declaration, bytecode_class_data, lower_body_hir,
    resolve_class, resolve_in_class,
};
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

fn type_node(node: &SyntaxNode) -> bool {
    matches!(node.kind(), K::ClassType | K::ArrayType | K::PrimitiveType)
}

fn non_reifiable(ty: &SyntaxNode, context: &SyntaxNode) -> bool {
    if ty.descendants().any(|n| {
        n.kind() == K::TypeArgList
            && n.children().any(|arg| {
                arg.kind() != K::WildcardType
                    || arg
                        .child_tokens()
                        .any(|t| matches!(t.kind(), K::ExtendsKw | K::SuperKw))
            })
    }) {
        return true;
    }
    let text = ty.to_full_string();
    let name = text.trim().trim_end_matches("[]").trim();
    parameter_in_scope(context, name)
}

fn annotation_named(annotation: &SyntaxNode, wanted: &str) -> bool {
    super::annotation_use::name(annotation)
        .is_some_and(|name| name == wanted || name.ends_with(&format!(".{wanted}")))
}

fn annotation_text_named(text: &str, wanted: &str) -> bool {
    let head = text
        .trim()
        .trim_start_matches('@')
        .split('(')
        .next()
        .unwrap_or("")
        .trim();
    head == wanted || head.ends_with(&format!(".{wanted}"))
}

fn literal_value(token: &SyntaxToken) -> String {
    let raw = token.text();
    let inner = raw
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(raw);
    let mut value = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => value.push('\n'),
            Some('t') => value.push('\t'),
            Some('r') => value.push('\r'),
            Some('b') => value.push('\u{8}'),
            Some('f') => value.push('\u{c}'),
            Some('s') => value.push(' '),
            Some('"') => value.push('"'),
            Some('\'') => value.push('\''),
            Some('\\') => value.push('\\'),
            Some(other) => value.push(other),
            None => {}
        }
    }
    value
}

fn suppression_matches(token: &SyntaxToken, category: &str) -> bool {
    let value = literal_value(token);
    value == category || value == "all"
}

fn suppressed(node: &SyntaxNode, category: &str) -> bool {
    node.ancestors().any(|owner| {
        owner
            .children()
            .filter(|n| n.kind() == K::Modifiers)
            .any(|mods| {
                mods.children()
                    .filter(|n| n.kind() == K::Annotation)
                    .any(|ann| {
                        annotation_named(&ann, "SuppressWarnings")
                            && ann
                                .descendants_with_tokens()
                                .filter_map(jux_syntax::SyntaxElement::into_token)
                                .filter(|t| t.kind() == K::StringLiteral)
                                .any(|token| suppression_matches(&token, category))
                    })
            })
    })
}

fn safe_varargs(method: &SyntaxNode) -> bool {
    method
        .children()
        .filter(|n| n.kind() == K::Modifiers)
        .any(|mods| {
            mods.children()
                .any(|n| n.kind() == K::Annotation && annotation_named(&n, "SafeVarargs"))
        })
}

fn shape_safe_varargs(method: &jux_stub::MethodDeclShape) -> bool {
    method
        .annotations
        .iter()
        .any(|annotation| annotation_text_named(annotation, "SafeVarargs"))
}

fn non_reifiable_text(ty: &str) -> bool {
    let ty = ty.trim();
    let Some(start) = ty.find('<') else {
        return false;
    };
    let Some(end) = ty.rfind('>') else {
        return false;
    };
    if end <= start {
        return false;
    }
    let inner = &ty[start + 1..end];
    let mut depth = 0_u32;
    let mut last = 0;
    let mut parts = Vec::new();
    for (i, ch) in inner.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(inner[last..i].trim());
                last = i + 1;
            }
            _ => {}
        }
    }
    parts.push(inner[last..].trim());
    parts.iter().any(|arg| *arg != "?")
}

fn raw_conversion(from: &str, to: &str) -> bool {
    let from = from.trim();
    let to = to.trim();
    !from.contains('<') && to.contains('<') && simple(from) == simple(to) && !to.ends_with("<?>")
}

fn inferred_type<'a>(
    facts: &'a jux_types::BodyInferenceResult,
    node: &SyntaxNode,
) -> Option<&'a str> {
    facts
        .expr_types
        .iter()
        .find(|(range, _, _)| *range == node.text_range())
        .map(|(_, ty, _)| ty.as_str())
}

fn boxed_primitive(ty: &str) -> Option<&'static str> {
    match ty.trim() {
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

fn functional_return(shape: &jux_stub::TypeDeclShape, args: &[&str]) -> Option<String> {
    if shape.kind != jux_stub::TypeKind::Interface {
        return None;
    }
    let mut methods = shape.methods.iter().filter(|method| {
        !method.constructor
            && !method
                .modifiers
                .split_whitespace()
                .any(|m| matches!(m, "static" | "default" | "private"))
    });
    let method = methods.next()?;
    if methods.next().is_some() {
        return None;
    }
    let index = shape
        .type_params
        .iter()
        .position(|p| p.split_whitespace().next() == Some(method.return_type.trim()))?;
    args.get(index).map(|s| (*s).to_owned())
}

struct FunctionalContext<'a> {
    facts: &'a jux_types::BodyInferenceResult,
    base: jux_base::Utf8Offset,
    class: ClassId,
    owner: Option<&'a SyntaxNode>,
}

impl Check<'_> {
    pub(super) fn varargs(&mut self, root: &SyntaxNode) {
        for param in root.descendants().filter(|n| n.kind() == K::Param) {
            self.varargs_parameter(&param);
        }
        for field in root.descendants().filter(|n| n.kind() == K::FieldDecl) {
            self.varargs_field_references(root, &field);
        }
        let db = self.db;
        let file = self.file;
        let map = file_source_map(db, file);
        for (index, anchor) in map.body_anchors.iter().enumerate() {
            let body = BodyId::new(
                db,
                file,
                u32::try_from(index).expect("body count is bounded by file size"),
            );
            let tree = &lower_body_hir(db, body).root;
            let facts = jux_types::infer_body(db, body);
            let base = anchor.base;
            let owner = root.descendants().find(|n| {
                matches!(n.kind(), K::MethodDecl | K::ConstructorDecl)
                    && n.text_range()
                        .to_usize_range()
                        .contains(&(base.as_u32() as usize))
            });
            let context = FunctionalContext {
                facts,
                base,
                class: ClassId::new(db, file, anchor.owner),
                owner: owner.as_ref(),
            };
            for call in tree.descendants().filter(|n| n.kind() == K::CallExpr) {
                self.varargs_call(root, &call, facts, base, owner.as_ref());
                self.check_resolved_varargs(&call, facts, base, owner.as_ref());
                self.check_raw_call(&call, facts, base, owner.as_ref());
                self.unchecked_functional_call(&call, &context);
                self.exact_reference_constraints(&call, &context);
            }
            for decl in tree
                .descendants()
                .filter(|n| n.kind() == K::LocalVarDeclStmt)
            {
                let Some(target) = decl.children().find(type_node) else {
                    continue;
                };
                if let Some(method) = owner.as_ref() {
                    self.varargs_escape(method, &decl, &target, base);
                }
                for var in decl.children().filter(|n| n.kind() == K::VarDeclarator) {
                    let Some(value) = var.children().find(|n| !matches!(n.kind(), K::ArrayDim))
                    else {
                        continue;
                    };
                    self.unchecked_functional_value(&value, &target.to_full_string(), &context);
                    let Some(from) = inferred_type(facts, &value) else {
                        continue;
                    };
                    let to = target.to_full_string();
                    if raw_conversion(from, &to)
                        && !suppressed(&decl, "unchecked")
                        && !owner.as_ref().is_some_and(|n| suppressed(n, "unchecked"))
                    {
                        self.lint(
                            "unchecked",
                            "type/unchecked-assignment",
                            format!("unchecked conversion from {from} to {}", to.trim()),
                            absolute(value.text_range(), base),
                        );
                    }
                }
            }
        }
    }

    fn local_type(&self, scope: ClassId, name: &str) -> Option<ClassId> {
        let db = self.db;
        let shape = file_decl_shape(db, scope.file(db));
        let mut parent = Some(scope.index(db));
        while let Some(index) = parent {
            if let Some((child, _)) = shape
                .types
                .iter()
                .enumerate()
                .find(|(_, ty)| ty.parent == Some(index) && ty.name == name)
            {
                return Some(ClassId::new(
                    db,
                    scope.file(db),
                    u32::try_from(child).expect("type count is bounded by file size"),
                ));
            }
            let ty = shape.types.get(index as usize)?;
            if ty.name == name {
                return Some(ClassId::new(db, scope.file(db), index));
            }
            parent = ty.parent;
        }
        resolve_class(db, scope.file(db), name)
    }

    fn exact_reference_constraints(&mut self, call: &SyntaxNode, context: &FunctionalContext<'_>) {
        let Some((_, id)) = context
            .facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())
        else {
            return;
        };
        let class = class_members(self.db, id.class(self.db));
        let Some(method) = class.methods.get(id.index(self.db) as usize) else {
            return;
        };
        if method.type_params.is_empty() {
            return;
        }
        let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let args: Vec<_> = args.children().collect();
        for (reference, formal) in args.iter().zip(&method.params) {
            if reference.kind() != K::MethodRefExpr {
                continue;
            }
            if self.reference_conflicts(reference, &formal.ty, method, &args, context) {
                self.emit(
                    "type/incompatible-bounds",
                    "method reference parameter constraints conflict with the invocation arguments",
                    absolute(call.text_range(), context.base),
                );
                return;
            }
        }
    }

    fn reference_conflicts(
        &self,
        reference: &SyntaxNode,
        formal: &str,
        method: &jux_stub::MethodDeclShape,
        args: &[SyntaxNode],
        context: &FunctionalContext<'_>,
    ) -> bool {
        let Some((interface_name, generic_args)) = formal.split_once('<') else {
            return false;
        };
        let Some(generic_args) = generic_args.strip_suffix('>') else {
            return false;
        };
        let Some(interface) = self.local_type(context.class, interface_name.trim()) else {
            return false;
        };
        let interface = class_members(self.db, interface);
        if interface.kind != jux_stub::TypeKind::Interface {
            return false;
        }
        let mut sam = interface.methods.iter().filter(|m| {
            !m.modifiers
                .split_whitespace()
                .any(|s| matches!(s, "static" | "default" | "private"))
        });
        let Some(sam) = sam.next().filter(|_| sam.next().is_none()) else {
            return false;
        };
        let Some(receiver) = reference.children().next() else {
            return false;
        };
        if receiver.kind() != K::NameExpr {
            return false;
        }
        let receiver_name = receiver.to_full_string();
        let Some(receiver_class) = self.local_type(context.class, receiver_name.trim()) else {
            return false;
        };
        let Some(name) = reference.last_token() else {
            return false;
        };
        let receiver_shape = class_members(self.db, receiver_class);
        let mut candidates = receiver_shape
            .methods
            .iter()
            .filter(|m| m.name == name.text());
        let Some(target) = candidates.next().filter(|_| candidates.next().is_none()) else {
            return false;
        };
        if !target.modifiers.split_whitespace().any(|m| m == "static")
            || target.params.len() != sam.params.len()
            || target.params.iter().any(|p| p.varargs)
        {
            return false;
        }
        for (sam_param, target_param) in sam.params.iter().zip(&target.params) {
            let Some(required) = boxed_primitive(&target_param.ty) else {
                continue;
            };
            let Some(index) = interface
                .type_params
                .iter()
                .position(|p| p.split_whitespace().next() == Some(sam_param.ty.trim()))
            else {
                continue;
            };
            let Some(variable) = generic_args.split(',').nth(index).map(str::trim) else {
                continue;
            };
            if !method
                .type_params
                .iter()
                .any(|p| p.split_whitespace().next() == Some(variable))
            {
                continue;
            }
            for (arg, param) in args.iter().zip(&method.params) {
                if param.ty.trim() == variable
                    && inferred_type(context.facts, arg)
                        .and_then(boxed_primitive)
                        .is_some_and(|actual| actual != required)
                {
                    return true;
                }
            }
        }
        false
    }

    fn functional_result(&self, target: &str) -> Option<String> {
        let (name, args) = target.trim().split_once('<')?;
        let args = args.strip_suffix('>')?;
        let mut parts = Vec::new();
        let mut depth = 0_u32;
        let mut start = 0;
        for (i, c) in args.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    parts.push(args[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(args[start..].trim());
        let db = self.db;
        let file = self.file;
        if let Some(class) = resolve_class(db, file, name.trim()) {
            return functional_return(class_members(db, class), &parts);
        }
        let shape = file_decl_shape(db, file);
        let candidates = shape
            .imports
            .iter()
            .filter(|i| !i.is_static)
            .filter_map(|i| {
                if i.wildcard {
                    Some(format!("{}.{}", i.path, name.trim()))
                } else if simple(&i.path) == name.trim() {
                    Some(i.path.clone())
                } else {
                    None
                }
            });
        for fqn in candidates.chain(std::iter::once(name.trim().to_owned())) {
            if let Some(class) = bytecode_class_data(db, file.view(db), &fqn)
                && let Some(result) = functional_return(&class, &parts)
            {
                return Some(result);
            }
        }
        None
    }

    fn unchecked_functional_call(&mut self, call: &SyntaxNode, context: &FunctionalContext<'_>) {
        let Some((_, id)) = context
            .facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())
        else {
            return;
        };
        let shape = class_members(self.db, id.class(self.db));
        let Some(method) = shape.methods.get(id.index(self.db) as usize) else {
            return;
        };
        let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        for (arg, formal) in args.children().zip(&method.params) {
            self.unchecked_functional_value(&arg, &formal.ty, context);
        }
    }

    fn unchecked_functional_value(
        &mut self,
        value: &SyntaxNode,
        target: &str,
        context: &FunctionalContext<'_>,
    ) {
        if !matches!(value.kind(), K::LambdaExpr | K::MethodRefExpr)
            || context.owner.is_some_and(|n| suppressed(n, "unchecked"))
            || suppressed(value, "unchecked")
        {
            return;
        }
        let Some(expected) = self.functional_result(target) else {
            return;
        };
        let actual = if value.kind() == K::LambdaExpr {
            value
                .children()
                .find(|n| n.kind() != K::LambdaParamList)
                .and_then(|n| inferred_type(context.facts, &n).map(str::to_owned))
        } else {
            let Some(receiver) = value.children().next() else {
                return;
            };
            if receiver.kind() != K::ThisExpr {
                return;
            }
            let Some(name) = value.last_token() else {
                return;
            };
            class_members(self.db, context.class)
                .methods
                .iter()
                .find(|m| m.name == name.text() && m.params.is_empty())
                .map(|m| m.return_type.clone())
        };
        if actual
            .as_deref()
            .is_some_and(|from| raw_conversion(from, &expected))
        {
            self.lint(
                "unchecked",
                "type/unchecked-functional-result",
                "unchecked conversion of functional expression result",
                absolute(value.text_range(), context.base),
            );
        }
    }

    fn check_resolved_varargs(
        &mut self,
        call: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
        owner: Option<&SyntaxNode>,
    ) {
        let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let args: Vec<_> = args.children().collect();
        if let Some((_, id)) = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())
        {
            let class = id.class(self.db);
            let shape = class_members(self.db, class);
            let Some(method) = shape.methods.get(id.index(self.db) as usize) else {
                return;
            };
            let Some(param) = method.params.last().filter(|p| p.varargs) else {
                return;
            };
            if args.len() == method.params.len() {
                self.inexact_varargs(param, &args, facts, base);
                if args
                    .last()
                    .and_then(|a| inferred_type(facts, a))
                    .is_some_and(|t| t.ends_with("[]") || t == "null")
                {
                    return;
                }
            }
            let element = param.ty.trim_end_matches("[]");
            if args.len() == method.params.len()
                && method
                    .type_params
                    .iter()
                    .any(|p| p.split_whitespace().next() == Some(element))
                && let Some(tail) = args.last()
                && let Some((_, producer)) = facts
                    .resolved_calls
                    .iter()
                    .find(|(r, _)| *r == tail.text_range())
            {
                let declaring = producer.class(self.db);
                if let Some(result) = class_members(self.db, declaring)
                    .methods
                    .get(producer.index(self.db) as usize)
                {
                    self.check_element_access(
                        declaring,
                        &result.return_type,
                        owner,
                        absolute(call.text_range(), base),
                    );
                }
            }
            let element = method
                .type_params
                .iter()
                .find_map(|p| {
                    let (name, bound) = p.split_once(" extends ")?;
                    (name.trim() == element)
                        .then(|| bound.split('&').next().unwrap_or(bound).trim())
                })
                .unwrap_or(element);
            self.check_element_access(class, element, owner, absolute(call.text_range(), base));
            return;
        }
        self.binary_varargs(call, facts, base, &args);
    }
    fn check_element_access(
        &mut self,
        class: ClassId,
        element: &str,
        owner: Option<&SyntaxNode>,
        span: jux_base::Utf8Range,
    ) {
        let shape = class_members(self.db, class);
        let source = file_decl_shape(self.db, class.file(self.db));
        let nested = source
            .types
            .iter()
            .enumerate()
            .find(|(_, ty)| ty.name == simple(element) && ty.parent == Some(class.index(self.db)))
            .map(|(i, _)| {
                ClassId::new(
                    self.db,
                    class.file(self.db),
                    u32::try_from(i).expect("type count is bounded by file size"),
                )
            });
        let Some(element_class) =
            nested.or_else(|| resolve_class(self.db, class.file(self.db), element))
        else {
            return;
        };
        let source = file_decl_shape(self.db, element_class.file(self.db));
        let caller = file_decl_shape(self.db, self.file);
        let Some(ty) = source.types.get(element_class.index(self.db) as usize) else {
            return;
        };
        let private = ty.modifiers.split_whitespace().any(|m| m == "private");
        let package_private = !ty
            .modifiers
            .split_whitespace()
            .any(|m| matches!(m, "public" | "protected" | "private"));
        let inaccessible = (private
            && (class.file(self.db) != self.file
                || owner
                    .and_then(|n| n.ancestors().find(|a| a.kind() == K::ClassDecl))
                    .and_then(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
                    .is_none_or(|n| n.text() != shape.name)))
            || (package_private && source.package != caller.package);
        if inaccessible {
            self.emit(
                "type/inaccessible-varargs-type",
                format!("variable arity element type {element} is inaccessible"),
                span,
            );
        }
    }
    fn binary_varargs(
        &mut self,
        call: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
        args: &[SyntaxNode],
    ) {
        let Some((_, Symbol::Bytecode(id))) = facts
            .resolved_symbols
            .iter()
            .find(|(range, _)| *range == call.text_range())
        else {
            return;
        };
        let Some(shape) =
            bytecode_class_data(self.db, self.file.view(self.db), id.class_name(self.db))
        else {
            return;
        };
        let Some(signature) = id.signature(self.db).as_deref() else {
            return;
        };
        let Some(name) = signature.split('(').next() else {
            return;
        };
        let Some(method) = shape.methods.iter().find(|m| {
            m.name == name
                && m.params.len() == args.len()
                && m.params.last().is_some_and(|p| p.varargs)
        }) else {
            return;
        };
        if method
            .annotations
            .iter()
            .any(|a| a.contains("PolymorphicSignature"))
        {
            return;
        }
        if let Some(param) = method.params.last() {
            self.inexact_varargs(param, args, facts, base);
        }
    }

    fn inexact_varargs(
        &mut self,
        param: &jux_stub::ParamShape,
        args: &[SyntaxNode],
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        let Some(arg) = args.last() else { return };
        let Some(actual) = inferred_type(facts, arg) else {
            return;
        };
        if (actual == "null"
            && arg.kind() == K::LiteralExpr
            && !matches!(
                param.ty.trim_end_matches("[]"),
                "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
            ))
            || matches!(
                param.ty.as_str(),
                "Object" | "java.lang.Object" | "Object[]" | "java.lang.Object[]"
            ) && actual.ends_with("[]")
                && !matches!(actual, "Object[]" | "java.lang.Object[]")
                && !matches!(
                    actual.trim_end_matches("[]"),
                    "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
                )
        {
            self.lint(
                "default",
                "type/inexact-varargs-call",
                "inexact non-varargs call of variable arity method",
                absolute(arg.text_range(), base),
            );
        }
    }

    fn check_raw_call(
        &mut self,
        call: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
        owner: Option<&SyntaxNode>,
    ) {
        let lint_suppressed =
            owner.is_some_and(|n| suppressed(n, "unchecked")) || suppressed(call, "unchecked");
        let Some((_, id)) = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())
        else {
            return;
        };
        let class = id.class(self.db);
        let shape = class_members(self.db, class);
        if shape.type_params.is_empty() {
            return;
        }
        let Some(method) = shape.methods.get(id.index(self.db) as usize) else {
            return;
        };
        if method.modifiers.split_whitespace().any(|m| m == "static") || method.params.is_empty() {
            return;
        }
        let Some(callee) = call.children().find(|n| n.kind() == K::FieldAccessExpr) else {
            return;
        };
        let Some(receiver) = callee.children().next() else {
            return;
        };
        let Some(receiver_ty) = inferred_type(facts, &receiver) else {
            return;
        };
        if receiver_ty.contains('<') || simple(receiver_ty) != shape.name {
            return;
        }
        let erased_formal = method.params.iter().any(|p| {
            p.ty.contains('<')
                || shape
                    .type_params
                    .iter()
                    .chain(&method.type_params)
                    .any(|t| {
                        t.split_whitespace()
                            .next()
                            .is_some_and(|name| p.ty.trim_end_matches("[]") == name)
                    })
        });
        if erased_formal && !lint_suppressed {
            self.lint(
                "unchecked",
                "type/unchecked-raw-call",
                "unchecked invocation on a raw type",
                absolute(call.text_range(), base),
            );
        }
        let Some(var) = call.parent().filter(|n| n.kind() == K::VarDeclarator) else {
            return;
        };
        let Some(decl) = var.parent().filter(|n| n.kind() == K::LocalVarDeclStmt) else {
            return;
        };
        let Some(target) = decl.children().find(type_node) else {
            return;
        };
        let ret = method.return_type.trim();
        if method.type_params.iter().any(|p| p.trim() == ret)
            && !matches!(
                target.to_full_string().trim(),
                "Object" | "java.lang.Object" | "var"
            )
        {
            self.emit(
                "type/incompatible-assignment",
                "the erased return type of a raw invocation is not assignable to the target type",
                absolute(call.text_range(), base),
            );
        }
    }

    fn enclosing_class_of(&self, node: &SyntaxNode) -> Option<ClassId> {
        let map = file_source_map(self.db, self.file);
        let range = node.text_range();
        let (index, _) = map
            .type_spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.full_range.contains_range(range))
            .min_by_key(|(_, span)| span.full_range.len())?;
        let index = u32::try_from(index).expect("type count is bounded by file size");
        Some(ClassId::new(self.db, self.file, index))
    }

    fn binary_shape(&self, name: &str) -> Option<std::sync::Arc<jux_stub::TypeDeclShape>> {
        let db = self.db;
        let view = self.file.view(db);
        let shape = file_decl_shape(db, self.file);
        if name.contains('.') {
            return binary_declaration(db, view, name).map(|(_, ty)| ty);
        }
        if let Some(import) = shape
            .imports
            .iter()
            .find(|i| !i.wildcard && !i.is_module && i.path.rsplit('.').next() == Some(name))
            && let Some(decl) = binary_declaration(db, view, &import.path).map(|(_, ty)| ty)
        {
            return Some(decl);
        }
        if let Some(package) = &shape.package
            && let Some(decl) =
                binary_declaration(db, view, &format!("{package}.{name}")).map(|(_, ty)| ty)
        {
            return Some(decl);
        }
        let mut result =
            binary_declaration(db, view, &format!("java.lang.{name}")).map(|(_, ty)| ty);
        for import in shape.imports.iter().filter(|i| i.wildcard && !i.is_module) {
            if let Some(decl) =
                binary_declaration(db, view, &format!("{}.{name}", import.path)).map(|(_, ty)| ty)
            {
                if result.is_some() {
                    return None;
                }
                result = Some(decl);
            }
        }
        result
    }

    #[expect(
        clippy::too_many_lines,
        reason = "field method-reference analysis walks the SAM and target declarations inline"
    )]
    fn varargs_field_references(&mut self, _root: &SyntaxNode, field: &SyntaxNode) {
        if suppressed(field, "unchecked") {
            return;
        }
        let Some(ty) = field.children().find(type_node) else {
            return;
        };
        let target = ty.to_full_string().replace(char::is_whitespace, "");
        let raw = target.split('<').next().unwrap_or(&target);
        let scope = self.enclosing_class_of(field);
        let source = scope
            .and_then(|class| resolve_in_class(self.db, class, raw))
            .or_else(|| resolve_class(self.db, self.file, raw));
        let binary = if source.is_none() {
            self.binary_shape(raw)
        } else {
            None
        };
        let Some(interface) = source
            .map(|class| class_members(self.db, class))
            .or(binary.as_deref())
        else {
            return;
        };
        if interface.kind != jux_stub::TypeKind::Interface {
            return;
        }
        let mut methods = interface
            .methods
            .iter()
            .filter(|method| !method.constructor);
        let Some(sam) = methods.next() else {
            return;
        };
        if methods.next().is_some() {
            return;
        }
        let sam_len = sam.params.len();
        for reference in field.descendants().filter(|n| n.kind() == K::MethodRefExpr) {
            let Some(name) = reference.last_token() else {
                continue;
            };
            let constructor = name.kind() == K::NewKw;
            let owner_name = reference
                .children()
                .next()
                .map(|n| n.to_full_string())
                .unwrap_or_default();
            if !constructor && owner_name.trim() != "this" {
                continue;
            }
            let target_class = if constructor {
                scope
                    .and_then(|class| resolve_in_class(self.db, class, owner_name.trim()))
                    .or_else(|| resolve_class(self.db, self.file, owner_name.trim()))
            } else {
                scope
            };
            let Some(target_class) = target_class else {
                continue;
            };
            let target_shape = class_members(self.db, target_class);
            let mut candidates = target_shape.methods.iter().filter(|method| {
                if constructor {
                    method.constructor && method.name == owner_name.trim()
                } else {
                    !method.constructor && method.name == name.text()
                }
            });
            let Some(method) = candidates.next() else {
                continue;
            };
            if candidates.next().is_some() || shape_safe_varargs(method) {
                continue;
            }
            let Some(last) = method.params.last().filter(|param| param.varargs) else {
                continue;
            };
            let element = last.ty.trim().trim_end_matches("[]");
            let base = element.split('<').next().unwrap_or(element).trim();
            let generic_parameter = target_shape
                .type_params
                .iter()
                .chain(&method.type_params)
                .any(|param| param.split_whitespace().next() == Some(base));
            if (!generic_parameter && !non_reifiable_text(&last.ty))
                || sam_len < method.params.len().saturating_sub(1)
            {
                continue;
            }
            if sam_len == method.params.len()
                && sam
                    .params
                    .last()
                    .is_some_and(|param| param.ty.trim().ends_with("[]"))
            {
                continue;
            }
            self.lint(
                "unchecked",
                "type/unchecked-generic-array-creation",
                "unchecked generic array creation for variable arity method reference",
                reference.text_range(),
            );
        }
    }
    fn varargs_escape(
        &mut self,
        method: &SyntaxNode,
        decl: &SyntaxNode,
        target: &SyntaxNode,
        base: jux_base::Utf8Offset,
    ) {
        if !safe_varargs(method) || suppressed(method, "varargs") || suppressed(decl, "varargs") {
            return;
        }
        let Some(params) = method.children().find(|n| n.kind() == K::ParamList) else {
            return;
        };
        let Some(param) = params.children().filter(|n| n.kind() == K::Param).last() else {
            return;
        };
        if !param.child_tokens().any(|t| t.kind() == K::DotDotDot) {
            return;
        }
        let Some(ty) = param.children().find(type_node) else {
            return;
        };
        if !non_reifiable(&ty, &param) {
            return;
        }
        let Some(name) = param.child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let target_text = target.to_full_string();
        if !matches!(
            target_text.trim(),
            "Object" | "java.lang.Object" | "Object[]" | "java.lang.Object[]"
        ) {
            return;
        }
        for var in decl.children().filter(|n| n.kind() == K::VarDeclarator) {
            if let Some(value) = var.children().find(|n| n.kind() == K::NameExpr)
                && value
                    .first_token()
                    .is_some_and(|token| token.text() == name.text())
            {
                self.lint(
                    "varargs",
                    "type/varargs-unsafe-use",
                    "possible heap pollution from exposing a varargs parameter",
                    absolute(value.text_range(), base),
                );
            }
        }
    }

    fn varargs_call(
        &mut self,
        root: &SyntaxNode,
        call: &SyntaxNode,
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
        owner: Option<&SyntaxNode>,
    ) {
        if owner.is_some_and(|n| suppressed(n, "unchecked")) || suppressed(call, "unchecked") {
            return;
        }
        let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let args: Vec<_> = args.children().collect();
        if let Some((_, id)) = facts
            .resolved_calls
            .iter()
            .find(|(range, _)| *range == call.text_range())
        {
            self.resolved_varargs_call(call, *id, &args, facts, base);
            return;
        }
        if facts
            .resolved_symbols
            .iter()
            .any(|(range, _)| *range == call.text_range())
        {
            return;
        }
        let Some(callee) = call.children().find(|n| n.kind() == K::NameExpr) else {
            return;
        };
        let Some(name) = callee.first_token() else {
            return;
        };
        let candidates: Vec<_> = root
            .descendants()
            .filter(|n| {
                if n.kind() != K::MethodDecl
                    || !n
                        .child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == name.text())
                {
                    return false;
                }
                let Some(params) = n.children().find(|p| p.kind() == K::ParamList) else {
                    return false;
                };
                let params: Vec<_> = params.children().filter(|p| p.kind() == K::Param).collect();
                params.last().is_some_and(|last| {
                    last.child_tokens().any(|t| t.kind() == K::DotDotDot)
                        && args.len() >= params.len().saturating_sub(1)
                })
            })
            .collect();
        let [method] = candidates.as_slice() else {
            return;
        };
        if safe_varargs(method) {
            return;
        }
        let Some(params) = method.children().find(|n| n.kind() == K::ParamList) else {
            return;
        };
        let params: Vec<_> = params.children().filter(|n| n.kind() == K::Param).collect();
        let Some(last) = params.last() else {
            return;
        };
        if !last.child_tokens().any(|t| t.kind() == K::DotDotDot) {
            return;
        }
        let Some(element) = last.children().find(type_node) else {
            return;
        };
        let fixed = params.len() - 1;
        if args.len() == params.len()
            && inferred_type(facts, &args[fixed])
                .is_some_and(|ty| ty.ends_with("[]") || ty == "null")
        {
            return;
        }
        let element_name = element.to_full_string();
        let generic_parameter = parameter_in_scope(last, element_name.trim());
        let unsafe_array = if generic_parameter {
            args[fixed..]
                .iter()
                .filter_map(|arg| inferred_type(facts, arg))
                .any(|ty| ty.contains('<') && !ty.ends_with("<?>"))
        } else {
            non_reifiable(&element, last)
        };
        if unsafe_array {
            self.lint(
                "unchecked",
                "type/unchecked-generic-array-creation",
                "unchecked generic array creation for variable arity invocation",
                absolute(call.text_range(), base),
            );
        }
    }

    fn resolved_varargs_call(
        &mut self,
        call: &SyntaxNode,
        id: MethodId,
        args: &[SyntaxNode],
        facts: &jux_types::BodyInferenceResult,
        base: jux_base::Utf8Offset,
    ) {
        let class = id.class(self.db);
        let shape = class_members(self.db, class);
        let Some(method) = shape.methods.get(id.index(self.db) as usize) else {
            return;
        };
        if method.constructor || shape_safe_varargs(method) {
            return;
        }
        let Some(last) = method.params.last().filter(|param| param.varargs) else {
            return;
        };
        let fixed = method.params.len() - 1;
        if args.len() < fixed {
            return;
        }
        if args.len() == method.params.len()
            && inferred_type(facts, &args[fixed])
                .is_some_and(|ty| ty.ends_with("[]") || ty == "null")
        {
            return;
        }
        let element = last.ty.trim().trim_end_matches("[]");
        let base_name = element.split('<').next().unwrap_or(element).trim();
        let generic_parameter = shape
            .type_params
            .iter()
            .chain(&method.type_params)
            .any(|param| param.split_whitespace().next() == Some(base_name));
        let unsafe_array = if generic_parameter {
            args[fixed..]
                .iter()
                .filter_map(|arg| inferred_type(facts, arg))
                .any(|ty| ty.contains('<') && !ty.ends_with("<?>"))
        } else {
            non_reifiable_text(&last.ty)
        };
        if unsafe_array {
            self.lint(
                "unchecked",
                "type/unchecked-generic-array-creation",
                "unchecked generic array creation for variable arity invocation",
                absolute(call.text_range(), base),
            );
        }
    }

    fn varargs_parameter(&mut self, param: &SyntaxNode) {
        let Some(dots) = param.child_tokens().find(|t| t.kind() == K::DotDotDot) else {
            return;
        };
        if let Some(dim) = param.children().find(|n| n.kind() == K::ArrayDim) {
            self.emit(
                "semantic/varargs-old-array-syntax",
                "a variable arity parameter cannot have array brackets after its name",
                dim.text_range(),
            );
        }
        let Some(ty) = param.children().find(type_node) else {
            return;
        };
        let Some(method) = param
            .ancestors()
            .find(|n| matches!(n.kind(), K::MethodDecl | K::ConstructorDecl))
        else {
            return;
        };
        if non_reifiable(&ty, param) && !safe_varargs(&method) && !suppressed(param, "unchecked") {
            self.lint(
                "unchecked",
                "type/unchecked-varargs",
                "possible heap pollution from a parameterized varargs type",
                dots.text_range(),
            );
        }
    }
}

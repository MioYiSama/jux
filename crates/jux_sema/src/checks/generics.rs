//! Checks on type-parameter scopes, intersection bounds and reifiable names.

use super::{Check, has, incompatible_return, simple};
use jux_augment::class_members;
use jux_db::{file_decl_shape, file_source_map};
use jux_hir::{bytecode_class_data, resolve_class, resolve_class_at, resolve_in_class};
use jux_stub::{TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

fn identifier(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.child_tokens().find(|t| t.kind() == K::Ident)
}
fn class_name(node: &SyntaxNode) -> String {
    node.children()
        .filter(|n| n.kind() == K::ClassTypeSegment)
        .filter_map(|n| identifier(&n))
        .map(|t| t.text().to_owned())
        .collect::<Vec<_>>()
        .join(".")
}
fn type_node(node: &SyntaxNode) -> Option<SyntaxNode> {
    match node.kind() {
        K::ClassType | K::ArrayType | K::PrimitiveType | K::WildcardType => Some(node.clone()),
        _ => node.children().find_map(|n| type_node(&n)),
    }
}
fn type_text(node: &SyntaxNode) -> String {
    if node.kind() == K::WildcardType {
        let bound = node
            .children()
            .find(|n| matches!(n.kind(), K::ClassType | K::ArrayType))
            .map(|n| type_text(&n));
        if node.child_tokens().any(|t| t.kind() == K::ExtendsKw) {
            return bound.map_or_else(|| "?".to_owned(), |b| format!("? extends {b}"));
        }
        if node.child_tokens().any(|t| t.kind() == K::SuperKw) {
            return bound.map_or_else(|| "?".to_owned(), |b| format!("? super {b}"));
        }
        return "?".to_owned();
    }
    node.to_full_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}
fn type_base_name(node: &SyntaxNode) -> String {
    if node.kind() == K::ClassType {
        return class_name(node);
    }
    node.descendants()
        .find(|n| n.kind() == K::ClassType)
        .map_or_else(String::new, |n| class_name(&n))
}
fn is_java_lang_type(name: &str) -> bool {
    matches!(
        name,
        "Object"
            | "String"
            | "Class"
            | "Number"
            | "Integer"
            | "Double"
            | "Long"
            | "Boolean"
            | "Character"
            | "Byte"
            | "Short"
            | "Float"
            | "Void"
            | "Enum"
            | "Exception"
            | "RuntimeException"
            | "Throwable"
            | "Error"
            | "AutoCloseable"
            | "Runnable"
            | "Comparable"
            | "Iterable"
            | "CharSequence"
            | "StringBuilder"
            | "Cloneable"
    )
}

fn builtin_normalized(name: &str) -> Option<&str> {
    let name = name.trim();
    if name.is_empty() || name.contains('<') || name.ends_with("[]") {
        return None;
    }
    if !name.contains('.') {
        if matches!(
            name,
            "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double" | "void"
        ) || is_java_lang_type(name)
            || matches!(
                name,
                "IOException"
                    | "FileNotFoundException"
                    | "EOFException"
                    | "Closeable"
                    | "Serializable"
            )
        {
            return Some(name);
        }
        return None;
    }
    if let Some(rest) = name.strip_prefix("java.lang.")
        && !rest.contains('.')
        && is_java_lang_type(rest)
    {
        return Some(rest);
    }
    if let Some(rest) = name.strip_prefix("java.io.")
        && matches!(
            rest,
            "IOException" | "FileNotFoundException" | "EOFException" | "Closeable" | "Serializable"
        )
    {
        return Some(rest);
    }
    None
}

fn builtin_subtype(from: &str, to: &str) -> bool {
    if from == to {
        return true;
    }
    let (Some(from), Some(to)) = (builtin_normalized(from), builtin_normalized(to)) else {
        return false;
    };
    if from == to || to == "Object" {
        return true;
    }
    match to {
        "CharSequence" => matches!(from, "String" | "StringBuilder"),
        "Throwable" => matches!(
            from,
            "Exception"
                | "RuntimeException"
                | "Error"
                | "IOException"
                | "FileNotFoundException"
                | "EOFException"
                | "SQLException"
                | "InterruptedException"
                | "ReflectiveOperationException"
                | "ClassNotFoundException"
                | "NoSuchMethodException"
                | "NoSuchFieldException"
                | "IllegalAccessException"
                | "InstantiationException"
                | "IllegalArgumentException"
                | "IllegalStateException"
                | "NullPointerException"
                | "IndexOutOfBoundsException"
                | "ClassCastException"
                | "ArithmeticException"
                | "NumberFormatException"
                | "UnsupportedOperationException"
                | "AssertionError"
        ),
        "Exception" => matches!(
            from,
            "RuntimeException"
                | "IOException"
                | "FileNotFoundException"
                | "EOFException"
                | "SQLException"
                | "InterruptedException"
                | "ReflectiveOperationException"
                | "ClassNotFoundException"
                | "NoSuchMethodException"
                | "NoSuchFieldException"
                | "IllegalAccessException"
                | "InstantiationException"
                | "IllegalArgumentException"
                | "IllegalStateException"
                | "NullPointerException"
                | "IndexOutOfBoundsException"
                | "ClassCastException"
                | "ArithmeticException"
                | "NumberFormatException"
                | "UnsupportedOperationException"
        ),
        "RuntimeException" => matches!(
            from,
            "IllegalArgumentException"
                | "IllegalStateException"
                | "NullPointerException"
                | "IndexOutOfBoundsException"
                | "ClassCastException"
                | "ArithmeticException"
                | "NumberFormatException"
                | "UnsupportedOperationException"
        ),
        "Error" => matches!(from, "AssertionError"),
        "Number" => matches!(
            from,
            "Byte" | "Short" | "Integer" | "Long" | "Float" | "Double"
        ),
        _ => false,
    }
}

fn local_type(node: &SyntaxNode, name: &str) -> Option<SyntaxNode> {
    node.ancestors()
        .filter(|n| n.kind() == K::Block)
        .find_map(|block| {
            block
                .children()
                .filter(|n| {
                    n.kind() == K::LocalTypeDeclStmt
                        && n.text_range().start() < node.text_range().start()
                })
                .filter_map(|n| {
                    n.children().find(|c| {
                        matches!(
                            c.kind(),
                            K::ClassDecl
                                | K::RecordDecl
                                | K::EnumDecl
                                | K::InterfaceDecl
                                | K::AnnotationDecl
                        )
                    })
                })
                .find(|n| identifier(n).is_some_and(|id| id.text() == name))
        })
}

fn local_bound_mismatch(
    check: &Check<'_>,
    context: jux_hir::ClassId,
    param: &SyntaxNode,
    actual: &str,
) -> bool {
    param
        .children()
        .find(|n| n.kind() == K::TypeBound)
        .is_some_and(|bound| {
            bound
                .children()
                .filter(|n| n.kind() == K::ClassType)
                .any(|ty| check.incompatible_bound(Some(context), &class_name(&ty), actual))
        })
}

fn wildcard_return(
    db: &dyn jux_db::SourceDatabase,
    class: jux_hir::ClassId,
    node: &SyntaxNode,
    ret: &str,
) -> bool {
    let decl = class_members(db, class);
    let Some(index) = decl
        .type_params
        .iter()
        .position(|p| p.split_whitespace().next() == Some(ret.trim()))
    else {
        return false;
    };
    node.children()
        .filter(|n| n.kind() == K::ClassTypeSegment)
        .last()
        .and_then(|segment| segment.children().find(|n| n.kind() == K::TypeArgList))
        .and_then(|args| args.children().nth(index))
        .is_some_and(|arg| arg.kind() == K::WildcardType)
}

fn scope_owner(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::ClassDecl
            | K::InterfaceDecl
            | K::RecordDecl
            | K::MethodDecl
            | K::ConstructorDecl
            | K::FieldDecl
            | K::InitializerBlock
    )
}

fn static_scope(node: &SyntaxNode) -> bool {
    node.children()
        .find(|n| n.kind() == K::Modifiers)
        .is_some_and(|m| m.child_tokens().any(|t| t.text() == "static"))
        || matches!(node.kind(), K::InterfaceDecl | K::RecordDecl | K::EnumDecl)
        || (node.kind() != K::MethodDecl
            && node
                .parent()
                .filter(|p| p.kind() == K::ClassBody)
                .and_then(|p| p.parent())
                .is_some_and(|p| matches!(p.kind(), K::InterfaceDecl | K::AnnotationDecl)))
}

fn declares_member_type(owner: &SyntaxNode, name: &str) -> bool {
    owner
        .children()
        .find(|n| n.kind() == K::ClassBody)
        .is_some_and(|body| {
            body.children()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        K::ClassDecl | K::InterfaceDecl | K::RecordDecl | K::EnumDecl
                    )
                })
                .any(|n| identifier(&n).is_some_and(|id| id.text() == name))
        })
}

fn parameter_scope(node: &SyntaxNode, name: &str) -> Option<bool> {
    let mut blocked = false;
    let mut nested = false;
    for owner in node.ancestors().filter(scope_owner) {
        if nested && declares_member_type(&owner, name) {
            return None;
        }
        if owner
            .children()
            .find(|n| n.kind() == K::TypeParamList)
            .is_some_and(|list| {
                list.children()
                    .any(|param| identifier(&param).is_some_and(|id| id.text() == name))
            })
        {
            return Some(blocked);
        }
        if declares_member_type(&owner, name) {
            return None;
        }
        blocked |= static_scope(&owner);
        nested = true;
    }
    None
}

pub(super) fn parameter_in_scope(node: &SyntaxNode, name: &str) -> bool {
    parameter_scope(node, name) == Some(false)
}

fn substitute_type_params(text: &str, substitutions: &[(&str, Option<String>)]) -> Option<String> {
    let mut result = String::with_capacity(text.len());
    let mut previous = None;
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !(ch.is_alphanumeric() || ch == '_' || ch == '$') {
            result.push(ch);
            if !ch.is_whitespace() {
                previous = Some(ch);
            }
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(index, next)) = chars.peek() {
            if next.is_alphanumeric() || next == '_' || next == '$' {
                chars.next();
                end = index + next.len_utf8();
            } else {
                break;
            }
        }
        let token = &text[start..end];
        let replacement = if previous == Some('.') {
            None
        } else {
            substitutions.iter().find(|(name, _)| *name == token)
        };
        match replacement {
            Some((_, Some(value))) => result.push_str(value),
            Some((_, None)) => return None,
            None => result.push_str(token),
        }
        previous = token.chars().next_back();
    }
    Some(result)
}

fn generic_class(node: &SyntaxNode) -> bool {
    for owner in node.ancestors().filter(scope_owner) {
        if matches!(
            owner.kind(),
            K::ClassDecl | K::InterfaceDecl | K::RecordDecl
        ) && owner.children().any(|n| n.kind() == K::TypeParamList)
        {
            return true;
        }
        if static_scope(&owner) {
            return false;
        }
    }
    false
}

impl Check<'_> {
    pub(super) fn generic_declarations(&mut self, root: &SyntaxNode) {
        for node in root.descendants() {
            match node.kind() {
                K::ClassDecl if generic_class(&node) => {
                    self.generic_throwable(&node);
                }
                K::MethodDecl | K::VarDeclarator | K::Param => {
                    self.trailing_array_dimensions(&node);
                }
                K::NewExpr => self.anonymous_diamond_methods(&node),
                _ => {}
            }
        }
    }

    fn anonymous_diamond_methods(&mut self, node: &SyntaxNode) {
        let Some(ty) = node.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(segment) = ty
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .last()
        else {
            return;
        };
        let Some(args) = segment.children().find(|n| n.kind() == K::TypeArgList) else {
            return;
        };
        if args.children().next().is_some() {
            return;
        }
        let Some(body) = node.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        let Some(class) = resolve_class_at(self.db, self.file, &ty) else {
            return;
        };
        let Some(methods) = self.inherited_method_names(class) else {
            return;
        };
        for method in body.children().filter(|n| n.kind() == K::MethodDecl) {
            if method
                .children()
                .find(|n| n.kind() == K::Modifiers)
                .is_some_and(|m| m.child_tokens().any(|t| t.text() == "private"))
            {
                continue;
            }
            let Some(name) = identifier(&method) else {
                continue;
            };
            let count = method
                .children()
                .find(|n| n.kind() == K::ParamList)
                .map_or(0, |params| {
                    params.children().filter(|p| p.kind() == K::Param).count()
                });
            if !methods.contains(&(name.text().to_owned(), count)) {
                self.emit("semantic/diamond-anonymous-method", "a non-private method in a diamond anonymous class must override a supertype method", name.text_range());
            }
        }
    }

    fn inherited_method_names(
        &self,
        class: jux_hir::ClassId,
    ) -> Option<FxHashSet<(String, usize)>> {
        let mut methods = FxHashSet::default();
        for (name, count) in [
            ("equals", 1),
            ("hashCode", 0),
            ("toString", 0),
            ("clone", 0),
            ("finalize", 0),
        ] {
            methods.insert((name.to_owned(), count));
        }
        let mut pending = vec![class];
        let mut seen = FxHashSet::default();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            let decl = class_members(self.db, class);
            for method in &decl.methods {
                if !method.constructor
                    && !has(&method.modifiers, "private")
                    && !has(&method.modifiers, "static")
                {
                    methods.insert((method.name.clone(), method.params.len()));
                }
            }
            for parent in decl.extends.iter().chain(&decl.implements) {
                let name = parent.split('<').next().unwrap_or(parent).trim();
                if matches!(name, "Object" | "java.lang.Object") {
                    continue;
                }
                pending.push(resolve_class(self.db, class.file(self.db), name)?);
            }
        }
        Some(methods)
    }

    fn generic_throwable(&mut self, owner: &SyntaxNode) {
        let site = owner
            .children()
            .find(|n| n.kind() == K::TypeParamList)
            .map_or_else(
                || identifier(owner).map_or(owner.text_range(), |t| t.text_range()),
                |n| n.text_range(),
            );
        let Some(base) = owner
            .children()
            .find(|n| n.kind() == K::ExtendsClause)
            .and_then(|n| n.children().find(|n| n.kind() == K::ClassType))
        else {
            return;
        };
        let mut pending = if let Some(class) = resolve_class_at(self.db, self.file, &base) {
            class_members(self.db, class)
                .extends
                .iter()
                .map(|s| s.split('<').next().unwrap_or(s).trim().to_owned())
                .collect()
        } else {
            vec![class_name(&base)]
        };
        let mut seen = FxHashSet::default();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(class) = resolve_class(self.db, self.file, &name) {
                pending.extend(
                    class_members(self.db, class)
                        .extends
                        .iter()
                        .map(|s| s.split('<').next().unwrap_or(s).trim().to_owned()),
                );
            } else if let Some(decl) = self.binary_type(&name) {
                if name == "java.lang.Throwable" || name == "Throwable" {
                    self.emit(
                        "semantic/generic-throwable",
                        "a generic class cannot extend Throwable",
                        site,
                    );
                    return;
                }
                pending.extend(
                    decl.extends
                        .iter()
                        .map(|s| s.split('<').next().unwrap_or(s).trim().to_owned()),
                );
            } else if matches!(
                name.as_str(),
                "Throwable"
                    | "java.lang.Throwable"
                    | "Exception"
                    | "java.lang.Exception"
                    | "RuntimeException"
                    | "java.lang.RuntimeException"
                    | "Error"
                    | "java.lang.Error"
                    | "NullPointerException"
                    | "java.lang.NullPointerException"
            ) && !file_decl_shape(self.db, self.file)
                .imports
                .iter()
                .any(|import| {
                    !import.wildcard
                        && import.path.rsplit('.').next() == Some(name.as_str())
                        && !import.path.starts_with("java.lang.")
                })
            {
                self.emit(
                    "semantic/generic-throwable",
                    "a generic class cannot extend Throwable",
                    site,
                );
                return;
            }
        }
    }

    fn trailing_array_dimensions(&mut self, node: &SyntaxNode) {
        let trailing: Vec<_> = node
            .children()
            .filter(|n| n.kind() == K::ArrayDim)
            .collect();
        if trailing.is_empty() {
            return;
        }
        let owner = if node.kind() == K::VarDeclarator {
            node.parent()
        } else {
            Some(node.clone())
        };
        let Some(owner) = owner else { return };
        let base = owner
            .children()
            .find(|n| n.kind() == K::ArrayType)
            .map_or(0, |n| {
                n.children().filter(|d| d.kind() == K::ArrayDim).count()
            });
        let site = if node.kind() == K::MethodDecl {
            identifier(node)
        } else {
            trailing.last().and_then(SyntaxNode::last_token)
        };
        if base <= 255
            && base + trailing.len() > 255
            && let Some(last) = site
        {
            self.emit(
                "semantic/array-dimension-limit",
                "an array type cannot have more than 255 dimensions",
                last.text_range(),
            );
        }
    }

    pub(super) fn parameter_modifiers(&mut self, param: &SyntaxNode) {
        for child in param.children() {
            if child.kind() == K::PrimitiveType
                && let Some(t) = child.child_tokens().find(|t| t.kind() == K::VoidKw)
            {
                self.emit(
                    "semantic/void-parameter",
                    "a parameter cannot have type void",
                    t.text_range(),
                );
            }
            if param.kind() == K::ReceiverParam
                && child.kind() == K::Modifiers
                && let Some(t) = child.child_tokens().next()
            {
                self.emit(
                    "semantic/receiver-modifier",
                    "an explicit receiver allows only annotations",
                    t.text_range(),
                );
            }
        }
    }
    pub(super) fn type_parameters(&mut self, list: &SyntaxNode) {
        let mut direct = FxHashMap::default();
        for param in list.children().filter(|n| n.kind() == K::TypeParam) {
            let Some(id) = identifier(&param) else {
                continue;
            };
            let mut edge = None;
            if let Some(bound) = param.children().find(|n| n.kind() == K::TypeBound) {
                self.distinct_interfaces(&bound);
                let mut types = bound.children().filter(|n| n.kind() == K::ClassType);
                if let Some(first) = types.next() {
                    let target = class_name(&first);
                    if parameter_in_scope(&param, &target) {
                        if let Some(next) = types.next() {
                            self.emit(
                                "semantic/type-variable-intersection",
                                "a type variable bound cannot be followed by additional bounds",
                                next.text_range(),
                            );
                        }
                        edge = Some(target);
                    }
                }
            }
            if direct
                .insert(id.text().to_owned(), (edge, id.text_range()))
                .is_some()
            {
                self.emit(
                    "semantic/duplicate-type-parameter",
                    format!("duplicate type parameter {}", id.text()),
                    id.text_range(),
                );
            }
        }
        // Only direct variable bounds form cycles; Comparable<T> is a legal F-bound.
        for (name, (edge, range)) in &direct {
            let mut next = edge.as_ref();
            for _ in 0..direct.len() {
                let Some(key) = next else {
                    break;
                };
                if key == name {
                    self.emit(
                        "semantic/cyclic-type-bound",
                        format!("cyclic bound for {name}"),
                        *range,
                    );
                    break;
                }
                next = direct.get(key).and_then(|(target, _)| target.as_ref());
            }
        }
    }

    pub(super) fn distinct_interfaces(&mut self, clause: &SyntaxNode) {
        if clause.kind() == K::TypeBound {
            self.parameterized_bound_conflicts(clause);
        }
        let mut seen = FxHashSet::default();
        let mut parents = Vec::new();
        for node in clause.children() {
            if node.kind() == K::ArrayType {
                self.emit(
                    "semantic/invalid-type-bound",
                    "an array cannot be a type parameter bound",
                    node.text_range(),
                );
                continue;
            }
            if node.kind() != K::ClassType {
                continue;
            }
            let name = class_name(&node);
            if !seen.insert(name.clone()) {
                self.emit(
                    "semantic/repeated-interface",
                    format!("repeated interface or bound {name}"),
                    node.text_range(),
                );
            } else if clause.kind() == K::TypeBound
                && let Some(id) = resolve_class_at(self.db, self.file, &node)
            {
                parents.push((id, node));
            }
        }
        for (i, (id, node)) in parents.iter().enumerate() {
            let id = *id;
            for (other, other_node) in &parents[..i] {
                let other = *other;
                let db = self.db;
                for a in &class_members(db, id).methods {
                    if a.constructor || has(&a.modifiers, "static") || has(&a.modifiers, "private")
                    {
                        continue;
                    }
                    for b in &class_members(db, other).methods {
                        if b.constructor
                            || has(&b.modifiers, "static")
                            || has(&b.modifiers, "private")
                            || a.name != b.name
                            || !a
                                .params
                                .iter()
                                .map(|p| &p.ty)
                                .eq(b.params.iter().map(|p| &p.ty))
                        {
                            continue;
                        }
                        if (incompatible_return(db, id, other, &a.return_type, &b.return_type)
                            && incompatible_return(db, other, id, &b.return_type, &a.return_type))
                            || (wildcard_return(db, id, node, &a.return_type)
                                && wildcard_return(db, other, other_node, &b.return_type))
                        {
                            self.emit(
                                "semantic/inherited-return-conflict",
                                format!("bounds supply incompatible return types for {}", a.name),
                                clause.text_range(),
                            );
                        } else if a.type_params.len() == b.type_params.len()
                            && a.type_params.iter().zip(&b.type_params).any(|(x, y)| {
                                x.split_once(" extends ").map(|(_, t)| simple(t))
                                    != y.split_once(" extends ").map(|(_, t)| simple(t))
                            })
                        {
                            self.emit(
                                "semantic/name-clash",
                                format!(
                                    "bounds supply incompatible generic declarations of {}",
                                    a.name
                                ),
                                clause.text_range(),
                            );
                        }
                    }
                }
            }
        }
    }

    fn parameterized_bound_conflicts(&mut self, clause: &SyntaxNode) {
        let mut bounds = clause.children().filter(|n| n.kind() == K::ClassType);
        let Some(first) = bounds.next() else { return };
        let name = class_name(&first);
        let source = resolve_class_at(self.db, self.file, &first);
        let binary = if source.is_none() {
            self.binary_type(&name)
        } else {
            None
        };
        let inherited: Vec<String> = if let Some(class) = source {
            let decl = class_members(self.db, class);
            if !decl.type_params.is_empty() {
                return;
            }
            decl.implements.clone()
        } else if let Some(decl) = binary {
            if !decl.type_params.is_empty() {
                return;
            }
            decl.implements.clone()
        } else if matches!(name.as_str(), "String" | "java.lang.String")
            && !file_decl_shape(self.db, self.file).imports.iter().any(|i| {
                !i.wildcard
                    && i.path.rsplit('.').next() == Some("String")
                    && i.path != "java.lang.String"
            })
        {
            vec!["java.lang.Comparable<java.lang.String>".to_owned()]
        } else {
            return;
        };
        for bound in bounds {
            let Some(segment) = bound
                .children()
                .filter(|n| n.kind() == K::ClassTypeSegment)
                .last()
            else {
                continue;
            };
            let Some(args) = segment.children().find(|n| n.kind() == K::TypeArgList) else {
                continue;
            };
            let actual: Vec<_> = args
                .children()
                .filter(|n| n.kind() == K::ClassType)
                .map(|n| class_name(&n))
                .collect();
            if actual.len() != args.children().count() {
                continue;
            }
            let conflict = inherited.iter().any(|parent| {
                let Some((raw, suffix)) = parent.split_once('<') else {
                    return false;
                };
                let Some(inner) = suffix.strip_suffix('>') else {
                    return false;
                };
                let bound_name = class_name(&bound);
                if simple(raw) != simple(&bound_name) {
                    return false;
                }
                if let Some(bound_id) = resolve_class_at(self.db, self.file, &bound) {
                    if resolve_class(self.db, self.file, raw.trim()) != Some(bound_id) {
                        return false;
                    }
                } else if raw.contains('.') && bound_name.contains('.') && raw.trim() != bound_name
                {
                    return false;
                }
                let expected: Vec<_> = inner.split(',').map(str::trim).collect();
                expected.len() == actual.len()
                    && expected
                        .iter()
                        .zip(&actual)
                        .any(|(a, b)| simple(a) != simple(b))
            });
            if conflict {
                self.emit(
                    "semantic/conflicting-parameterized-bounds",
                    "a type cannot inherit different arguments of the same interface",
                    bound.text_range(),
                );
            }
        }
    }

    fn type_variable_missing_member(
        &self,
        node: &SyntaxNode,
        variable: &str,
        member: &str,
    ) -> bool {
        let Some(parameter) = node.ancestors().filter(scope_owner).find_map(|owner| {
            owner
                .children()
                .find(|n| n.kind() == K::TypeParamList)
                .and_then(|list| {
                    list.children()
                        .find(|param| identifier(param).is_some_and(|id| id.text() == variable))
                })
        }) else {
            return false;
        };
        let Some(bound) = parameter.children().find(|n| n.kind() == K::TypeBound) else {
            return true;
        };
        let mut types = bound
            .children()
            .filter(|n| n.kind() == K::ClassType)
            .peekable();
        if types.peek().is_none() {
            return false;
        }
        let mut found = None;
        for ty in types {
            let Some(base) = resolve_class_at(self.db, self.file, &ty) else {
                return false;
            };
            if let Some(decl) = resolve_in_class(self.db, base, member) {
                if found.is_some_and(|prev| prev != decl) {
                    return true;
                }
                found = Some(decl);
            }
        }
        found.is_none()
            || parameter.ancestors().find(scope_owner) == node.ancestors().find(scope_owner)
                && node
                    .ancestors()
                    .take_while(|n| !scope_owner(n))
                    .any(|n| matches!(n.kind(), K::ExtendsClause | K::ImplementsClause))
    }

    pub(super) fn type_variable_qualifier(&mut self, node: &SyntaxNode) {
        if node.kind() == K::ClassLiteralExpr {
            if let Some(id) = node.first_token()
                && id.kind() == K::Ident
                && parameter_in_scope(node, id.text())
            {
                self.emit(
                    "semantic/type-variable-class-literal",
                    "a type variable has no class literal",
                    id.text_range(),
                );
            }
            return;
        }
        let Some(parent) = node.parent() else {
            return;
        };
        self.generic_type_use(node, &parent);
        let mut segments = node.children().filter(|n| n.kind() == K::ClassTypeSegment);
        let Some(first) = segments.next() else {
            return;
        };
        let Some(id) = identifier(&first) else {
            return;
        };
        let second = segments.next();
        if parameter_in_scope(node, id.text())
            && (second.as_ref().and_then(identifier).is_some_and(|member| {
                self.type_variable_missing_member(node, id.text(), member.text())
            }) || second.is_none()
                && matches!(
                    parent.kind(),
                    K::NewExpr
                        | K::CatchParam
                        | K::UnionType
                        | K::ExtendsClause
                        | K::ImplementsClause
                ))
        {
            self.emit(
                "semantic/type-variable-as-class",
                format!("{} is a type variable, not a class", id.text()),
                id.text_range(),
            );
            return;
        }
        if let Some(second) = second
            && first.children().any(|n| n.kind() == K::TypeArgList)
            && let Some(nested) = identifier(&second)
        {
            let db = self.db;
            let shape = file_decl_shape(db, self.file);
            if shape.types.iter().any(|child| {
                child.name == nested.text()
                    && child.parent.is_some_and(|i| {
                        let outer = &shape.types[i as usize];
                        outer.name == id.text()
                            && (has(&child.modifiers, "static")
                                || child.kind != TypeKind::Class
                                || outer.kind == TypeKind::Interface)
                    })
            }) {
                self.emit(
                    "semantic/static-member-of-parameterized-type",
                    "a static member type requires an unparameterized qualifier",
                    nested.text_range(),
                );
            }
        }
        if parent.kind() == K::NewExpr
            && let Some(args) = node
                .children()
                .filter(|s| s.kind() == K::ClassTypeSegment)
                .last()
                .and_then(|s| s.children().find(|n| n.kind() == K::TypeArgList))
        {
            for arg in args.children().filter(|n| n.kind() == K::WildcardType) {
                self.emit(
                    "semantic/wildcard-construction",
                    "a class instance creation requires exact type arguments",
                    arg.text_range(),
                );
            }
        }
    }

    fn generic_type_use(&mut self, node: &SyntaxNode, parent: &SyntaxNode) {
        let mut prefix = String::new();
        let mut outer_parameterized = false;
        let mut outer_raw_generic = false;
        let mut segments = node
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .peekable();
        let mut index = 0;
        let mut previous_class: Option<jux_hir::ClassId> = None;
        while let Some(segment) = segments.next() {
            let Some(name) = identifier(&segment) else {
                continue;
            };
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(name.text());
            let args = segment.children().find(|n| n.kind() == K::TypeArgList);
            let class = if index == 0
                && (parameter_in_scope(node, name.text())
                    || local_type(node, name.text()).is_some())
            {
                None
            } else if index == 0 {
                resolve_class_at(self.db, self.file, &segment)
            } else {
                previous_class
                    .and_then(|outer| self.nested_type(outer, name.text()))
                    .or_else(|| resolve_class(self.db, self.file, &prefix))
            };
            if index == 0 && parameter_scope(node, name.text()) == Some(true) {
                self.emit(
                    "semantic/static-type-parameter",
                    "a type parameter cannot be used from a static context",
                    name.text_range(),
                );
            }
            if let Some(args) = &args {
                self.generic_arguments(args, parent, segments.peek().is_none(), class);
                if class.is_none() && index == 0 {
                    self.local_generic_arguments(node, parent, name.text(), args);
                }
                if index == 0 && parameter_in_scope(node, name.text()) {
                    self.emit(
                        "semantic/type-variable-arguments",
                        "a type variable cannot have type arguments",
                        args.text_range(),
                    );
                }
            }
            if let Some(class) = class {
                if index == 0 {
                    self.static_member_type(node, &name, class);
                    if args.is_some() && self.raw_enclosing_instance(node, class) {
                        self.emit(
                            "semantic/parameterized-inner-of-raw-type",
                            "a member of a raw generic type cannot be parameterized",
                            name.text_range(),
                        );
                    }
                }
                (outer_parameterized, outer_raw_generic) = self.member_generic_use(
                    class,
                    &name,
                    args.as_ref(),
                    (outer_parameterized, outer_raw_generic),
                );
                if parent.kind() == K::NewExpr && segments.peek().is_none() {
                    self.class_creation(parent, &name, class);
                }
            } else {
                if !(index == 0
                    && (parameter_in_scope(node, name.text())
                        || local_type(node, name.text()).is_some()))
                {
                    self.binary_type_use(
                        &prefix,
                        args.as_ref(),
                        parent,
                        &name,
                        segments.peek().is_none(),
                    );
                }
                outer_parameterized = args.is_some();
                outer_raw_generic = false;
            }
            previous_class = class;
            index += 1;
        }
    }

    fn member_generic_use(
        &mut self,
        class: jux_hir::ClassId,
        name: &SyntaxToken,
        args: Option<&SyntaxNode>,
        outer: (bool, bool),
    ) -> (bool, bool) {
        let decl = class_members(self.db, class);
        let member = decl.parent.is_some()
            && !has(&decl.modifiers, "static")
            && decl.kind == TypeKind::Class;
        if outer.0 && decl.parent.is_some() && !member {
            self.emit(
                "semantic/static-member-of-parameterized-type",
                "a static member type requires an unparameterized qualifier",
                name.text_range(),
            );
        }
        if member && !decl.type_params.is_empty() {
            if outer.0 && args.is_none() {
                self.emit(
                    "semantic/raw-inner-of-parameterized-type",
                    "a generic inner class of a parameterized type requires type arguments",
                    name.text_range(),
                );
            } else if outer.1 && args.is_some() {
                self.emit(
                    "semantic/parameterized-inner-of-raw-type",
                    "a member of a raw generic type cannot be parameterized",
                    name.text_range(),
                );
            }
        }
        (
            args.is_some() || (outer.0 && member),
            (outer.1 && member) || (!decl.type_params.is_empty() && args.is_none()),
        )
    }

    fn nested_type(&self, outer: jux_hir::ClassId, name: &str) -> Option<jux_hir::ClassId> {
        let shape = file_decl_shape(self.db, outer.file(self.db));
        let index = shape
            .types
            .iter()
            .position(|child| child.parent == Some(outer.index(self.db)) && child.name == name)?;
        Some(jux_hir::ClassId::new(
            self.db,
            outer.file(self.db),
            u32::try_from(index).ok()?,
        ))
    }

    fn local_generic_arguments(
        &mut self,
        node: &SyntaxNode,
        parent: &SyntaxNode,
        name: &str,
        args: &SyntaxNode,
    ) {
        let Some(local) = local_type(node, name) else {
            return;
        };
        let Some(list) = local.children().find(|n| n.kind() == K::TypeParamList) else {
            return;
        };
        let Some(context) = node
            .ancestors()
            .find(|n| n.kind() == K::ClassDecl && n != &local)
            .and_then(|n| identifier(&n))
            .and_then(|id| resolve_class(self.db, self.file, id.text()))
        else {
            return;
        };
        let params: Vec<_> = list
            .children()
            .filter(|n| n.kind() == K::TypeParam)
            .collect();
        let arguments: Vec<_> = args.children().collect();
        if !arguments.is_empty() {
            for (param, arg) in params.iter().zip(&arguments) {
                let actual = if arg.kind() == K::WildcardType {
                    arg.children().find(|n| n.kind() == K::ClassType)
                } else if arg.kind() == K::ClassType {
                    Some(arg.clone())
                } else {
                    None
                };
                let Some(actual) = actual else { continue };
                let name = class_name(&actual);
                if arg.kind() == K::WildcardType
                    && arg.child_tokens().any(|t| t.kind() == K::ExtendsKw)
                    && !self.definitely_final(&name)
                {
                    continue;
                }
                if local_bound_mismatch(self, context, param, &name) {
                    self.emit(
                        "semantic/type-argument-bound",
                        format!("type argument {name} violates its bound"),
                        arg.text_range(),
                    );
                }
            }
        } else if parent.kind() == K::NewExpr {
            self.local_diamond_arguments(parent, &local, &params, context);
        }
    }

    fn local_diamond_arguments(
        &mut self,
        creation: &SyntaxNode,
        local: &SyntaxNode,
        params: &[SyntaxNode],
        context: jux_hir::ClassId,
    ) {
        let Some(args) = creation.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let expressions: Vec<_> = args.children().collect();
        let Some(body) = local.children().find(|n| n.kind() == K::ClassBody) else {
            return;
        };
        let mut constructors = body
            .children()
            .filter(|n| n.kind() == K::ConstructorDecl)
            .filter_map(|ctor| {
                let list = ctor.children().find(|n| n.kind() == K::ParamList)?;
                let formals: Vec<_> = list.children().filter(|n| n.kind() == K::Param).collect();
                (formals.len() == expressions.len()).then_some(formals)
            });
        let Some(formals) = constructors.next() else {
            return;
        };
        if constructors.next().is_some() {
            return;
        }
        for (formal, actual) in formals.iter().zip(&expressions) {
            if actual.kind() != K::LiteralExpr
                || actual
                    .first_token()
                    .is_none_or(|t| t.kind() != K::StringLiteral)
            {
                continue;
            }
            let Some(ty) = formal.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let name = class_name(&ty);
            if params.iter().any(|p| {
                identifier(p).is_some_and(|id| id.text() == name)
                    && local_bound_mismatch(self, context, p, "String")
            }) {
                self.emit(
                    "semantic/diamond-inference-bound",
                    "constructor argument violates the inferred type bound",
                    actual.text_range(),
                );
            }
        }
    }

    fn raw_enclosing_instance(&self, node: &SyntaxNode, class: jux_hir::ClassId) -> bool {
        let decl = class_members(self.db, class);
        if has(&decl.modifiers, "static") || decl.kind != TypeKind::Class {
            return false;
        }
        let Some(index) = decl.parent else {
            return false;
        };
        let outer = jux_hir::ClassId::new(self.db, class.file(self.db), index);
        if class_members(self.db, outer).type_params.is_empty() {
            return false;
        }
        for body in node.ancestors().filter(|n| n.kind() == K::ClassBody) {
            let Some(creation) = body.parent().filter(|n| n.kind() == K::NewExpr) else {
                continue;
            };
            let Some(ty) = creation.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            if resolve_class_at(self.db, self.file, &ty) != Some(outer) {
                continue;
            }
            return ty
                .children()
                .filter(|n| n.kind() == K::ClassTypeSegment)
                .last()
                .is_some_and(|segment| segment.children().all(|n| n.kind() != K::TypeArgList));
        }
        false
    }

    fn static_member_type(
        &mut self,
        node: &SyntaxNode,
        name: &SyntaxToken,
        class: jux_hir::ClassId,
    ) {
        if node.parent().is_some_and(|parent| {
            parent.kind() == K::NewExpr && parent.child_tokens().any(|t| t.kind() == K::Dot)
        }) {
            return;
        }
        let decl = class_members(self.db, class);
        if has(&decl.modifiers, "static") || decl.kind != TypeKind::Class {
            return;
        }
        let shape = file_decl_shape(self.db, class.file(self.db));
        let Some(owner) = decl
            .parent
            .and_then(|index| shape.types.get(index as usize))
        else {
            return;
        };
        if owner.type_params.is_empty() {
            return;
        }
        let mut blocked = false;
        for scope in node.ancestors().filter(scope_owner) {
            if matches!(
                scope.kind(),
                K::ClassDecl | K::InterfaceDecl | K::RecordDecl
            ) && identifier(&scope).is_some_and(|id| id.text() == owner.name)
            {
                if blocked {
                    self.emit("semantic/static-inner-type", "a non-static member type of a generic class requires an enclosing instance", name.text_range());
                }
                return;
            }
            blocked |= static_scope(&scope);
        }
    }

    fn binary_type_use(
        &mut self,
        prefix: &str,
        args: Option<&SyntaxNode>,
        parent: &SyntaxNode,
        name: &SyntaxToken,
        last: bool,
    ) {
        let Some(decl) = self.binary_type(prefix) else {
            return;
        };
        if let Some(args) = args {
            let count = args
                .children()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        K::ClassType | K::ArrayType | K::PrimitiveType | K::WildcardType
                    )
                })
                .count();
            if (count == 0 && decl.type_params.is_empty())
                || (count != 0 && count != decl.type_params.len())
            {
                self.emit(
                    "semantic/type-argument-arity",
                    format!("expected {} type arguments", decl.type_params.len()),
                    args.text_range(),
                );
            }
        }
        if parent.kind() == K::NewExpr && last {
            self.check_instantiation(parent, name, &decl);
        }
    }

    fn generic_arguments(
        &mut self,
        args: &SyntaxNode,
        parent: &SyntaxNode,
        last: bool,
        class: Option<jux_hir::ClassId>,
    ) {
        let arguments: Vec<_> = args
            .children()
            .filter(|n| {
                matches!(
                    n.kind(),
                    K::ClassType | K::ArrayType | K::PrimitiveType | K::WildcardType
                )
            })
            .collect();
        let diamond = arguments.is_empty();
        if diamond && (parent.kind() != K::NewExpr || !last) {
            self.emit(
                "semantic/illegal-diamond",
                "diamond is only allowed on the constructed class",
                args.text_range(),
            );
        } else if diamond && parent.children().any(|n| n.kind() == K::TypeArgList) {
            self.emit(
                "semantic/illegal-diamond",
                "diamond cannot be combined with explicit constructor type arguments",
                args.text_range(),
            );
        }
        for arg in &arguments {
            if arg.kind() == K::PrimitiveType {
                self.emit(
                    "semantic/primitive-type-argument",
                    "a type argument must be a reference type",
                    arg.text_range(),
                );
            }
        }
        if let Some(class) = class {
            if diamond {
                self.diamond_varargs_access(parent, class);
            }
            let count = class_members(self.db, class).type_params.len();
            if (diamond && count == 0) || (!diamond && arguments.len() != count) {
                self.emit(
                    "semantic/type-argument-arity",
                    format!("expected {count} type arguments"),
                    args.text_range(),
                );
            } else if class.file(self.db) == self.file {
                if diamond {
                    self.diamond_inference(parent, class);
                } else {
                    self.generic_argument_bounds(class, &arguments);
                }
            }
        }
        if diamond
            && parent.kind() == K::NewExpr
            && parent.children().any(|n| n.kind() == K::ClassBody)
            && self
                .file
                .view(self.db)
                .config(self.db)
                .source_level
                .feature()
                < 9
        {
            self.emit(
                "semantic/unsupported-feature",
                "diamond with an anonymous class requires Java 9 or later",
                args.text_range(),
            );
        }
    }

    fn diamond_varargs_access(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        if creation.kind() != K::NewExpr
            || !creation.children().any(|n| n.kind() == K::ClassBody)
            || creation
                .children()
                .find(|n| n.kind() == K::ArgList)
                .is_none_or(|args| args.children().next().is_some())
        {
            return;
        }
        let decl = class_members(self.db, class);
        let mut ctors = decl.methods.iter().filter(|m| m.constructor);
        let Some(ctor) = ctors.next() else { return };
        if ctors.next().is_some() || ctor.params.len() != 1 || !ctor.params[0].varargs {
            return;
        }
        let element = ctor.params[0].ty.trim().trim_end_matches("[]").trim();
        let Some(element) = resolve_in_class(self.db, class, element) else {
            return;
        };
        let shape = file_decl_shape(self.db, element.file(self.db));
        let Some(ty) = shape.types.get(element.index(self.db) as usize) else {
            return;
        };
        let caller = file_decl_shape(self.db, self.file);
        let inaccessible = if has(&ty.modifiers, "private") {
            let mut outer = element.index(self.db);
            while let Some(parent) = shape.types.get(outer as usize).and_then(|t| t.parent) {
                outer = parent;
            }
            let Some(top) = shape.types.get(outer as usize) else {
                return;
            };
            element.file(self.db) != self.file
                || !creation
                    .ancestors()
                    .filter(|n| n.kind() == K::ClassDecl)
                    .any(|n| identifier(&n).is_some_and(|id| id.text() == top.name))
        } else {
            !has(&ty.modifiers, "public") && shape.package != caller.package
        };
        if inaccessible {
            self.emit(
                "semantic/diamond-inaccessible-varargs",
                "the inferred anonymous constructor has an inaccessible varargs element type",
                creation.text_range(),
            );
        }
    }

    fn diamond_inference(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        self.diamond_constructor_bounds(creation, class);
        self.diamond_capture(creation, class);
        self.diamond_target_access(creation, class);
        self.diamond_recursive_bound(creation, class);
        self.diamond_enclosing_intersection(creation);
        let Some(declarator) = creation.parent().filter(|n| n.kind() == K::VarDeclarator) else {
            return;
        };
        let Some(owner) = declarator.parent() else {
            return;
        };
        let Some(target) = owner.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(target_args) = target
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .last()
            .and_then(|n| n.children().find(|n| n.kind() == K::TypeArgList))
        else {
            return;
        };
        let decl = class_members(self.db, class);
        let Some(target_class) = resolve_class_at(self.db, self.file, &target) else {
            return;
        };
        let params: Vec<_> = decl
            .type_params
            .iter()
            .filter_map(|p| p.split_whitespace().next())
            .collect();
        let matches_super = decl.extends.iter().chain(&decl.implements).any(|parent| {
            let Some((raw, suffix)) = parent.split_once('<') else {
                return false;
            };
            if resolve_in_class(self.db, class, raw.trim()) != Some(target_class) {
                return false;
            }
            let Some(inner) = suffix.strip_suffix('>') else {
                return false;
            };
            inner.split(',').map(str::trim).eq(params.iter().copied())
        });
        if !matches_super {
            return;
        }
        let arguments: Vec<_> = target_args
            .children()
            .filter(|n| matches!(n.kind(), K::ClassType | K::ArrayType | K::WildcardType))
            .collect();
        if arguments.len() == params.len() {
            self.generic_argument_bounds(class, &arguments);
        }
    }

    fn diamond_enclosing_intersection(&mut self, creation: &SyntaxNode) {
        if !creation.children().any(|n| n.kind() == K::ClassBody) {
            return;
        }
        for inner in creation.descendants().filter(|n| n.kind() == K::NewExpr) {
            let Some(outer) = inner.children().find(|n| n.kind() == K::NewExpr) else {
                continue;
            };
            let Some(ty) = outer.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let diamond = ty
                .children()
                .filter(|n| n.kind() == K::ClassTypeSegment)
                .last()
                .and_then(|n| n.children().find(|n| n.kind() == K::TypeArgList))
                .is_some_and(|args| args.children().next().is_none());
            if !diamond
                || outer
                    .children()
                    .find(|n| n.kind() == K::ArgList)
                    .is_some_and(|args| args.children().next().is_some())
            {
                continue;
            }
            let Some(class) = resolve_class_at(self.db, self.file, &ty) else {
                continue;
            };
            if class_members(self.db, class).type_params.iter().any(|p| {
                p.split_once(" extends ")
                    .is_some_and(|(_, b)| b.contains('&'))
            }) {
                self.emit(
                    "semantic/diamond-nondenotable-type",
                    "an inferred enclosing intersection type cannot appear in an anonymous class",
                    inner.text_range(),
                );
                return;
            }
        }
    }

    fn diamond_recursive_bound(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        if !creation.children().any(|n| n.kind() == K::ClassBody)
            || creation
                .children()
                .find(|n| n.kind() == K::ArgList)
                .is_some_and(|args| args.children().next().is_some())
        {
            return;
        }
        let Some(owner) = creation
            .parent()
            .filter(|n| n.kind() == K::VarDeclarator)
            .and_then(|n| n.parent())
        else {
            return;
        };
        let Some(target) = owner.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        if resolve_class_at(self.db, self.file, &target) != Some(class) {
            return;
        }
        let Some(args) = target
            .children()
            .filter(|n| n.kind() == K::ClassTypeSegment)
            .last()
            .and_then(|n| n.children().find(|n| n.kind() == K::TypeArgList))
        else {
            return;
        };
        let decl = class_members(self.db, class);
        for (param, arg) in decl.type_params.iter().zip(args.children()) {
            if arg.kind() != K::WildcardType || arg.children().next().is_some() {
                continue;
            }
            let Some((name, bound)) = param.split_once(" extends ") else {
                continue;
            };
            if bound
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .any(|part| part == name.trim())
            {
                self.emit(
                    "semantic/diamond-nondenotable-type",
                    "an anonymous diamond class cannot infer a fresh recursive type",
                    creation.text_range(),
                );
                break;
            }
        }
    }

    fn diamond_target_access(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        if !creation.children().any(|n| n.kind() == K::ClassBody) {
            return;
        }
        let Some(args) = creation.parent().filter(|n| n.kind() == K::ArgList) else {
            return;
        };
        let Some(index) = args.children().position(|n| n == *creation) else {
            return;
        };
        let Some(call) = args.parent().filter(|n| n.kind() == K::CallExpr) else {
            return;
        };
        let Some(access) = call.children().find(|n| n.kind() == K::FieldAccessExpr) else {
            return;
        };
        let Some(method_name) = identifier(&access) else {
            return;
        };
        let Some(receiver) = access.children().find(|n| n.kind() == K::NewExpr) else {
            return;
        };
        let Some(ty) = receiver.children().find(|n| n.kind() == K::ClassType) else {
            return;
        };
        let Some(receiver_class) = resolve_class_at(self.db, self.file, &ty) else {
            return;
        };
        let decl = class_members(self.db, receiver_class);
        let mut methods = decl.methods.iter().filter(|m| {
            !m.constructor
                && m.name == method_name.text()
                && m.params.len() == args.children().count()
        });
        let Some(method) = methods.next() else { return };
        if methods.next().is_some() {
            return;
        }
        let Some(formal) = method.params.get(index) else {
            return;
        };
        let Some((raw, generic)) = formal.ty.split_once('<') else {
            return;
        };
        if resolve_in_class(self.db, receiver_class, raw.trim()) != Some(class) {
            return;
        }
        let Some(generic) = generic.strip_suffix('>') else {
            return;
        };
        let shape = file_decl_shape(self.db, receiver_class.file(self.db));
        let inaccessible = generic.split(',').map(str::trim).any(|argument| {
            shape.types.iter().any(|nested| {
                nested.parent == Some(receiver_class.index(self.db))
                    && nested.name == argument
                    && has(&nested.modifiers, "private")
            })
        });
        if !inaccessible {
            return;
        }
        let mut outer = receiver_class.index(self.db);
        while let Some(parent) = shape.types.get(outer as usize).and_then(|t| t.parent) {
            outer = parent;
        }
        let Some(top) = shape.types.get(outer as usize) else {
            return;
        };
        if creation
            .ancestors()
            .filter(|n| n.kind() == K::ClassDecl)
            .any(|owner| identifier(&owner).is_some_and(|name| name.text() == top.name))
        {
            return;
        }
        self.emit(
            "semantic/diamond-inaccessible-type",
            "an anonymous diamond class cannot use an inaccessible inferred type",
            creation.text_range(),
        );
    }

    fn diamond_capture(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        if !creation.children().any(|n| n.kind() == K::ClassBody) {
            return;
        }
        if creation
            .parent()
            .and_then(|n| n.parent())
            .is_some_and(|owner| {
                owner
                    .children()
                    .find(|n| n.kind() == K::ClassType)
                    .and_then(|ty| {
                        ty.children()
                            .filter(|n| n.kind() == K::ClassTypeSegment)
                            .last()
                    })
                    .and_then(|segment| segment.children().find(|n| n.kind() == K::TypeArgList))
                    .is_some_and(|args| args.children().any(|arg| arg.kind() != K::WildcardType))
            })
        {
            return;
        }
        let Some(args) = creation.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let expressions: Vec<_> = args.children().collect();
        let decl = class_members(self.db, class);
        let mut constructors = decl
            .methods
            .iter()
            .filter(|m| m.constructor && m.params.len() == expressions.len());
        let Some(constructor) = constructors.next() else {
            return;
        };
        if constructors.next().is_some() {
            return;
        }
        let Some(root) = creation.ancestors().last() else {
            return;
        };
        for (formal, actual) in constructor.params.iter().zip(&expressions) {
            if actual.kind() != K::NameExpr
                || !decl
                    .type_params
                    .iter()
                    .any(|p| p.split_whitespace().next() == Some(formal.ty.trim()))
                || constructor
                    .params
                    .iter()
                    .filter(|p| p.ty == formal.ty)
                    .count()
                    != 1
            {
                continue;
            }
            let Some(name) = identifier(actual) else {
                continue;
            };
            let mut candidates = root.descendants().filter(|n| {
                n.kind() == K::VarDeclarator
                    && identifier(n).is_some_and(|t| t.text() == name.text())
            });
            let Some(variable) = candidates.next() else {
                continue;
            };
            if candidates.next().is_some() {
                continue;
            }
            let Some(owner) = variable.parent() else {
                continue;
            };
            let captured = owner
                .children()
                .find(|n| n.kind() == K::ClassType)
                .and_then(|ty| {
                    ty.children()
                        .filter(|n| n.kind() == K::ClassTypeSegment)
                        .last()
                })
                .and_then(|segment| segment.children().find(|n| n.kind() == K::TypeArgList))
                .is_some_and(|args| args.children().any(|n| n.kind() == K::WildcardType));
            if captured {
                self.emit(
                    "semantic/diamond-nondenotable-type",
                    "diamond cannot infer a captured type for an anonymous class",
                    actual.text_range(),
                );
            }
        }
    }

    fn diamond_constructor_bounds(&mut self, creation: &SyntaxNode, class: jux_hir::ClassId) {
        let Some(args) = creation.children().find(|n| n.kind() == K::ArgList) else {
            return;
        };
        let expressions: Vec<_> = args.children().collect();
        let decl = class_members(self.db, class);
        let mut constructors = decl
            .methods
            .iter()
            .filter(|m| m.constructor && m.params.len() == expressions.len());
        let Some(constructor) = constructors.next() else {
            return;
        };
        if constructors.next().is_some() {
            return;
        }
        for (formal, actual) in constructor.params.iter().zip(&expressions) {
            let Some(parameter) = decl
                .type_params
                .iter()
                .find(|p| p.split_whitespace().next() == Some(formal.ty.trim()))
            else {
                continue;
            };
            let Some((_, bounds)) = parameter.split_once(" extends ") else {
                continue;
            };
            if actual.kind() != K::LiteralExpr
                || actual
                    .first_token()
                    .is_none_or(|t| t.kind() != K::StringLiteral)
            {
                continue;
            }
            for bound in bounds.split('&').map(str::trim) {
                if decl
                    .type_params
                    .iter()
                    .any(|p| p.split_whitespace().next() == Some(bound))
                {
                    continue;
                }
                if self.incompatible_bound(Some(class), bound, "String") {
                    self.emit(
                        "semantic/diamond-inference-bound",
                        format!("constructor argument cannot satisfy {bound}"),
                        actual.text_range(),
                    );
                    break;
                }
            }
        }
    }

    fn generic_argument_bounds(&mut self, class: jux_hir::ClassId, arguments: &[SyntaxNode]) {
        let db = self.db;
        let decl = class_members(db, class);
        let substitutions: Vec<(&str, Option<String>)> = decl
            .type_params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let name = param.split_whitespace().next().unwrap_or_default();
                let replacement = arguments.get(index).and_then(|value| {
                    let value = type_node(value)?;
                    if value.kind() == K::WildcardType
                        && !value.child_tokens().any(|t| t.kind() == K::ExtendsKw)
                    {
                        return None;
                    }
                    let text = type_text(&value);
                    let value_name = type_base_name(&value);
                    if parameter_in_scope(&value, &value_name) {
                        return None;
                    }
                    Some(match text.strip_prefix("? extends ") {
                        Some(inner) => inner.trim().to_owned(),
                        None => text,
                    })
                });
                (name, replacement)
            })
            .collect();
        for (param, arg) in decl.type_params.iter().zip(arguments) {
            let wildcard = arg.kind() == K::WildcardType;
            let wildcard_extends = wildcard && arg.child_tokens().any(|t| t.kind() == K::ExtendsKw);
            let actual = if wildcard {
                arg.children()
                    .find(|n| matches!(n.kind(), K::ClassType | K::ArrayType))
            } else {
                type_node(arg)
            };
            let Some(actual) = actual else {
                continue;
            };
            let actual_text = type_text(&actual);
            let base_name = type_base_name(&actual);
            if parameter_in_scope(arg, &base_name) {
                continue;
            }
            if wildcard_extends && !self.definitely_final(&base_name) {
                if self.dependent_capture_conflict(class, param, arguments, &actual) {
                    self.emit(
                        "semantic/type-argument-bound",
                        format!(
                            "type argument {base_name} does not satisfy its dependent capture bound"
                        ),
                        arg.text_range(),
                    );
                }
                continue;
            }
            let Some((_, bounds)) = param.split_once(" extends ") else {
                continue;
            };
            let scope = self.enclosing_class_id(arg).or(Some(class));
            for bound in bounds.split('&').map(str::trim) {
                let Some(bound) = substitute_type_params(bound, &substitutions) else {
                    continue;
                };
                if self.incompatible_bound(scope, &bound, &actual_text) {
                    self.emit(
                        "semantic/type-argument-bound",
                        format!("type argument {actual_text} does not satisfy {bound}"),
                        arg.text_range(),
                    );
                    break;
                }
            }
        }
    }

    fn enclosing_class_id(&self, node: &SyntaxNode) -> Option<jux_hir::ClassId> {
        let map = file_source_map(self.db, self.file);
        let range = node.text_range();
        let (index, _) = map
            .type_spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.full_range.contains_range(range))
            .min_by_key(|(_, span)| span.full_range.len())?;
        let index = u32::try_from(index).ok()?;
        Some(jux_hir::ClassId::new(self.db, self.file, index))
    }

    fn type_known(&self, scope: Option<jux_hir::ClassId>, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        if let Some(rest) = text.strip_prefix('?') {
            let rest = rest.trim();
            if let Some(bound) = rest.strip_prefix("extends ") {
                return self.type_known(scope, bound);
            }
            if let Some(bound) = rest.strip_prefix("super ") {
                return self.type_known(scope, bound);
            }
            return rest.is_empty();
        }
        if let Some(component) = text.strip_suffix("[]") {
            return self.type_known(scope, component);
        }
        let head = text.split('<').next().unwrap_or(text).trim();
        if !head.contains('.')
            && matches!(
                head,
                "boolean"
                    | "byte"
                    | "short"
                    | "char"
                    | "int"
                    | "long"
                    | "float"
                    | "double"
                    | "void"
            )
        {
            return true;
        }
        if scope.is_some_and(|scope| resolve_in_class(self.db, scope, head).is_some())
            || resolve_class(self.db, self.file, head).is_some()
        {
            return true;
        }
        if self.binary_type(head).is_some() {
            return true;
        }
        builtin_normalized(head).is_some()
    }

    fn dependent_capture_conflict(
        &self,
        class: jux_hir::ClassId,
        param: &str,
        arguments: &[SyntaxNode],
        actual: &SyntaxNode,
    ) -> bool {
        let Some((_, bound)) = param.split_once(" extends ") else {
            return false;
        };
        let decl = class_members(self.db, class);
        let Some(index) = decl
            .type_params
            .iter()
            .position(|p| p.split_whitespace().next() == Some(bound.trim()))
        else {
            return false;
        };
        let Some(capture) = arguments.get(index).filter(|n| {
            n.kind() == K::WildcardType && n.child_tokens().any(|t| t.kind() == K::ExtendsKw)
        }) else {
            return false;
        };
        let Some(source) = resolve_class_at(self.db, self.file, actual) else {
            return false;
        };
        let declared = decl.type_params[index]
            .split_once(" extends ")
            .map_or("", |(_, bound)| bound);
        let explicit = capture
            .children()
            .find(|n| n.kind() == K::ClassType)
            .map(|n| class_name(&n));
        declared
            .split('&')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .chain(explicit.as_deref())
            .any(|name| {
                let Some(target) = resolve_in_class(self.db, source, name) else {
                    return false;
                };
                let source_decl = class_members(self.db, source);
                let target_decl = class_members(self.db, target);
                let source_final = has(&source_decl.modifiers, "final")
                    || matches!(source_decl.kind, TypeKind::Enum | TypeKind::Record);
                let target_final = has(&target_decl.modifiers, "final")
                    || matches!(target_decl.kind, TypeKind::Enum | TypeKind::Record);
                let both_classes =
                    source_decl.kind == TypeKind::Class && target_decl.kind == TypeKind::Class;
                if source_final
                    || declared.contains('&')
                        && target_decl.kind == TypeKind::Interface
                        && source_decl.kind == TypeKind::Class
                {
                    self.source_subtype(source, target) == Some(false)
                } else if target_final {
                    self.source_subtype(target, source) == Some(false)
                } else {
                    both_classes
                        && self.source_subtype(source, target) == Some(false)
                        && self.source_subtype(target, source) == Some(false)
                }
            })
    }

    fn source_subtype(&self, source: jux_hir::ClassId, target: jux_hir::ClassId) -> Option<bool> {
        let mut pending = vec![source];
        let mut seen = FxHashSet::default();
        let mut unknown = false;
        while let Some(current) = pending.pop() {
            if current == target {
                return Some(true);
            }
            if !seen.insert(current) {
                continue;
            }
            let decl = class_members(self.db, current);
            for parent in decl.extends.iter().chain(&decl.implements) {
                let name = parent.split('<').next().unwrap_or(parent).trim();
                if matches!(name, "Object" | "java.lang.Object") {
                    continue;
                }
                if let Some(id) = resolve_in_class(self.db, current, name) {
                    pending.push(id);
                } else {
                    unknown = true;
                }
            }
        }
        (!unknown).then_some(false)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "subtype checking covers source, binary and builtin hierarchies with unknown tracking"
    )]
    fn known_subtype(&self, scope: jux_hir::ClassId, actual: &str, bound: &str) -> bool {
        if jux_types::contained_subtype(self.db, scope, actual, bound) {
            return true;
        }
        let actual = actual.trim();
        let bound = bound.trim();
        if let Some(component) = actual.strip_prefix("? extends ") {
            return self.known_subtype(scope, component.trim(), bound);
        }
        if actual.starts_with('?') {
            return false;
        }
        if let (Some(a), Some(b)) = (actual.strip_suffix("[]"), bound.strip_suffix("[]")) {
            return self.known_subtype(scope, a, b);
        }
        let actual_head = actual.split('<').next().unwrap_or(actual).trim();
        let bound_head = bound.split('<').next().unwrap_or(bound).trim();
        if actual.ends_with("[]") {
            return matches!(
                builtin_normalized(bound_head),
                Some("Object" | "Cloneable" | "Serializable")
            ) || bound_head == "Object";
        }
        let target = resolve_in_class(self.db, scope, bound_head)
            .or_else(|| resolve_class(self.db, self.file, bound_head));
        let bound_builtin = builtin_normalized(bound_head);
        if target.is_none() && bound_builtin == Some("Object") {
            return true;
        }
        let actual_class = resolve_in_class(self.db, scope, actual_head)
            .or_else(|| resolve_class(self.db, self.file, actual_head));
        if let Some(class) = actual_class {
            let mut pending = vec![class];
            let mut seen = FxHashSet::default();
            let mut unknown = false;
            while let Some(current) = pending.pop() {
                if !seen.insert(current) {
                    continue;
                }
                if target == Some(current) {
                    return true;
                }
                let decl = class_members(self.db, current);
                for parent in decl.extends.iter().chain(&decl.implements) {
                    let raw = parent
                        .split('<')
                        .next()
                        .unwrap_or(parent)
                        .trim()
                        .replace(char::is_whitespace, "");
                    if raw == "Object" || raw == "java.lang.Object" {
                        continue;
                    }
                    if let Some(parent) = resolve_in_class(self.db, current, &raw)
                        .or_else(|| resolve_class(self.db, current.file(self.db), &raw))
                    {
                        pending.push(parent);
                    } else if builtin_subtype(&raw, bound_head) {
                        return true;
                    } else if builtin_normalized(&raw).is_none() {
                        unknown = true;
                    }
                }
            }
            return unknown;
        }
        if let Some(binary) = self.binary_type(actual_head) {
            if builtin_normalized(actual_head).is_some()
                && bound_builtin.is_some_and(|bound| builtin_subtype(&binary.name, bound))
            {
                return true;
            }
            let mut pending = vec![binary];
            let mut seen = FxHashSet::default();
            let mut unknown = false;
            while let Some(shape) = pending.pop() {
                let key = std::sync::Arc::as_ptr(&shape) as usize;
                if !seen.insert(key) {
                    continue;
                }
                for parent in shape.extends.iter().chain(&shape.implements) {
                    let raw = parent
                        .split('<')
                        .next()
                        .unwrap_or(parent)
                        .trim()
                        .replace(char::is_whitespace, "");
                    if let Some(parent) = resolve_class(self.db, self.file, &raw)
                        && target == Some(parent)
                    {
                        return true;
                    }
                    if let Some(parent) = self.binary_type(&raw) {
                        pending.push(parent);
                    } else if builtin_subtype(&raw, bound_head) {
                        return true;
                    } else if builtin_normalized(&raw).is_none() {
                        unknown = true;
                    }
                }
            }
            return unknown;
        }
        builtin_subtype(actual_head, bound_head)
    }

    fn incompatible_bound(
        &self,
        scope: Option<jux_hir::ClassId>,
        bound: &str,
        actual: &str,
    ) -> bool {
        let bound = bound.trim();
        let actual = actual.trim();
        if bound.is_empty() || actual.is_empty() {
            return false;
        }
        if !self.type_known(scope, bound) || !self.type_known(scope, actual) {
            return false;
        }
        if simple(bound) == "Object" && !bound.contains('<') {
            return false;
        }
        let Some(scope) = scope else {
            return false;
        };
        !self.known_subtype(scope, actual, bound)
    }

    fn definitely_final(&self, name: &str) -> bool {
        if let Some(class) = resolve_class(self.db, self.file, name) {
            let decl = class_members(self.db, class);
            return has(&decl.modifiers, "final")
                || decl.kind == TypeKind::Enum
                || decl.kind == TypeKind::Record;
        }
        if let Some(decl) = self.binary_type(name) {
            return has(&decl.modifiers, "final")
                || decl.kind == TypeKind::Enum
                || decl.kind == TypeKind::Record;
        }
        matches!(
            name,
            "String"
                | "java.lang.String"
                | "Integer"
                | "java.lang.Integer"
                | "Boolean"
                | "java.lang.Boolean"
        )
    }

    fn binary_type(&self, name: &str) -> Option<Arc<TypeDeclShape>> {
        let db = self.db;
        let view = self.file.view(db);
        let shape = file_decl_shape(db, self.file);
        let binary =
            |name: &str| jux_hir::binary_declaration(db, view, name).map(|(_, shape)| shape);
        if name.contains('.') {
            return binary(name);
        }
        if let Some(import) = shape
            .imports
            .iter()
            .find(|i| !i.wildcard && !i.is_module && i.path.rsplit('.').next() == Some(name))
        {
            return binary(&import.path);
        }
        if let Some(package) = &shape.package
            && let Some(decl) = bytecode_class_data(db, view, &format!("{package}.{name}"))
        {
            return Some(decl);
        }
        let mut result = bytecode_class_data(db, view, &format!("java.lang.{name}"));
        for import in shape.imports.iter().filter(|i| i.wildcard && !i.is_module) {
            if let Some(decl) = bytecode_class_data(db, view, &format!("{}.{name}", import.path)) {
                if result.is_some() {
                    return None;
                }
                result = Some(decl);
            }
        }
        result
    }

    fn class_creation(&mut self, node: &SyntaxNode, name: &SyntaxToken, class: jux_hir::ClassId) {
        let decl = class_members(self.db, class);
        if node.parent().is_some_and(|n| n.kind() == K::NewExpr)
            && node
                .descendants()
                .any(|n| n.kind() == K::TypeArgList && n.children().next().is_none())
        {
            for bound in decl
                .type_params
                .iter()
                .filter_map(|p| p.split_once(" extends ").map(|(_, b)| b))
                .flat_map(|b| b.split('&'))
            {
                if let Some(id) = resolve_in_class(self.db, class, bound.trim())
                    && !has(&class_members(self.db, id).modifiers, "public")
                    && file_decl_shape(self.db, id.file(self.db)).package
                        != file_decl_shape(self.db, self.file).package
                {
                    self.emit(
                        "semantic/inaccessible-type",
                        format!("inferred type argument {bound} is not accessible in this package"),
                        name.text_range(),
                    );
                }
            }
        }
        self.check_instantiation(node, name, decl);
    }

    fn check_instantiation(&mut self, node: &SyntaxNode, name: &SyntaxToken, decl: &TypeDeclShape) {
        if decl.kind == TypeKind::Enum {
            self.emit(
                "semantic/enum-instantiation",
                "an enum cannot be explicitly instantiated",
                name.text_range(),
            );
        } else if (matches!(decl.kind, TypeKind::Interface | TypeKind::Annotation)
            || has(&decl.modifiers, "abstract"))
            && !node.children().any(|n| n.kind() == K::ClassBody)
        {
            self.emit(
                "semantic/abstract-instantiation",
                "an abstract type cannot be directly instantiated",
                name.text_range(),
            );
        }
    }

    fn array_creation(&mut self, node: &SyntaxNode) {
        if let Some(ty) = node.children().find(|n| n.kind() == K::ClassType) {
            let variable = ty
                .children()
                .find(|n| n.kind() == K::ClassTypeSegment)
                .and_then(|segment| identifier(&segment))
                .is_some_and(|name| parameter_in_scope(&ty, name.text()));
            let non_reifiable =
                ty.descendants()
                    .filter(|n| n.kind() == K::TypeArgList)
                    .any(|args| {
                        args.children().any(|arg| {
                            arg.kind() != K::WildcardType
                                || arg
                                    .children()
                                    .any(|n| n.kind() == K::ClassType || n.kind() == K::ArrayType)
                        })
                    });
            if variable || non_reifiable {
                self.emit(
                    "semantic/generic-array-creation",
                    "an array element type must be reifiable",
                    ty.text_range(),
                );
            }
        }
        let has_initializer = node.children().any(|n| n.kind() == K::ArrayInit);
        let mut empty_seen = false;
        let mut sized_seen = false;
        for dim in node.children().filter(|n| n.kind() == K::ArrayDim) {
            let sized = dim.children().any(|n| n.kind() != K::Annotation);
            if sized && (empty_seen || has_initializer) {
                self.emit("semantic/invalid-array-dimension", "array dimensions with expressions must precede empty dimensions and cannot accompany an initializer", dim.text_range());
            }
            empty_seen |= !sized;
            sized_seen |= sized;
        }
        if !sized_seen && !has_initializer {
            self.emit(
                "semantic/invalid-array-dimension",
                "array creation requires a dimension expression or an initializer",
                node.text_range(),
            );
        }
    }

    pub(super) fn array_dimensions(&mut self, node: &SyntaxNode) {
        const MAX_DIMS: usize = 255;
        if node.kind() == K::NewArrayExpr {
            self.array_creation(node);
        }
        // JVMS 4.3.2 limits array descriptors, including unspecified dimensions.
        let count = node.children().filter(|n| n.kind() == K::ArrayDim).count();
        if count > MAX_DIMS {
            let site = if node.kind() == K::NewArrayExpr {
                node.first_token()
            } else {
                node.last_token()
            };
            self.emit(
                "semantic/array-dimension-limit",
                "an array type cannot have more than 255 dimensions",
                site.map_or(node.text_range(), |t| t.text_range()),
            );
        }
    }
}

//! Method declaration restrictions and abstract implementation obligations.

use super::{Check, has, ordinal, simple};
use jux_augment::class_members;
use jux_db::{SourceDatabase, file_decl_shape, file_source_map};
use jux_hir::{ClassId, bytecode_class_data, resolve_in_class};
use jux_stub::{MethodDeclShape, TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use jux_types::MethodSignature;
use rustc_hash::FxHashSet;

enum ReceiverType {
    Source(ClassId),
    Binary(std::sync::Arc<TypeDeclShape>),
    Shadowed,
}

fn parents(db: &dyn SourceDatabase, class: ClassId) -> (Vec<ClassId>, bool) {
    let mut found = Vec::new();
    let mut seen = FxHashSet::default();
    let mut stack = vec![class];
    let mut complete = true;
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if id != class {
            found.push(id);
        }
        let ty = class_members(db, id);
        for name in ty.extends.iter().chain(&ty.implements) {
            let name = name.split('<').next().unwrap_or(name).trim();
            if let Some(parent) = resolve_in_class(db, id, name) {
                stack.push(parent);
            } else if !matches!(name, "Object" | "java.lang.Object") {
                complete = false;
            }
        }
    }
    (found, complete)
}

fn is_subtype(db: &dyn SourceDatabase, child: ClassId, parent: ClassId) -> bool {
    child == parent || parents(db, child).0.contains(&parent)
}

fn object_method(method: &MethodDeclShape) -> bool {
    let p = &method.params;
    match method.name.as_str() {
        "equals" => p.len() == 1 && simple(&p[0].ty) == "Object",
        "hashCode" | "toString" | "getClass" | "notify" | "notifyAll" => p.is_empty(),
        "wait" => {
            p.is_empty()
                || (p.len() == 1 && p[0].ty == "long")
                || (p.len() == 2 && p[0].ty == "long" && p[1].ty == "int")
        }
        _ => false,
    }
}

fn checked_exception(db: &dyn SourceDatabase, class: ClassId, name: &str) -> bool {
    let name = simple(name);
    if matches!(name, "RuntimeException" | "Error") {
        return false;
    }
    if matches!(
        name,
        "Exception" | "Throwable" | "IOException" | "ReflectiveOperationException"
    ) {
        return true;
    }
    let Some(id) = resolve_in_class(db, class, name) else {
        return false;
    };
    let mut stack = vec![id];
    let mut seen = FxHashSet::default();
    while let Some(current) = stack.pop() {
        if !seen.insert(current) {
            continue;
        }
        let ty = class_members(db, current);
        if matches!(ty.name.as_str(), "RuntimeException" | "Error") {
            return false;
        }
        for base in &ty.extends {
            let name = simple(base);
            if matches!(name, "RuntimeException" | "Error") {
                return false;
            }
            if matches!(
                name,
                "Exception" | "Throwable" | "IOException" | "ReflectiveOperationException"
            ) {
                return true;
            }
            if let Some(parent) = resolve_in_class(db, current, base) {
                stack.push(parent);
            }
        }
    }
    false
}

fn abstract_method(owner: &TypeDeclShape, method: &MethodDeclShape) -> bool {
    has(&method.modifiers, "abstract")
        || (owner.kind == TypeKind::Interface
            && !has(&method.modifiers, "default")
            && !has(&method.modifiers, "static")
            && !has(&method.modifiers, "private"))
}

pub(super) fn binary_parent(
    db: &dyn SourceDatabase,
    class: ClassId,
    name: &str,
) -> Option<(String, std::sync::Arc<TypeDeclShape>)> {
    let name = name.split('<').next().unwrap_or(name).trim();
    let file = class.file(db);
    let shape = file_decl_shape(db, file);
    let mut candidates = Vec::new();
    if name.contains('.') {
        candidates.push(name.to_owned());
    }
    for import in &shape.imports {
        if import.is_static || import.is_module {
            continue;
        }
        if import.wildcard {
            candidates.push(format!("{}.{name}", import.path));
        } else if import.path.rsplit('.').next() == Some(name) {
            candidates.push(import.path.clone());
        }
    }
    if let Some(package) = &shape.package {
        candidates.push(format!("{package}.{name}"));
    }
    candidates.push(format!("java.lang.{name}"));
    candidates.push(name.to_owned());
    candidates.into_iter().find_map(|candidate| {
        bytecode_class_data(db, file.view(db), &candidate)
            .map(|declaration| (candidate, declaration))
    })
}

fn binary_ancestors(
    db: &dyn SourceDatabase,
    class: ClassId,
    bases: &[ClassId],
) -> Option<Vec<std::sync::Arc<TypeDeclShape>>> {
    let mut pending = Vec::new();
    for owner in std::iter::once(&class).chain(bases) {
        let ty = class_members(db, *owner);
        for name in ty.extends.iter().chain(&ty.implements) {
            if resolve_in_class(db, *owner, name.split('<').next().unwrap_or(name).trim()).is_none()
                && !matches!(name.as_str(), "Object" | "java.lang.Object")
            {
                pending.push((*owner, name.clone()));
            }
        }
    }
    let mut seen = FxHashSet::default();
    let mut declarations = Vec::new();
    while let Some((context, name)) = pending.pop() {
        if matches!(name.as_str(), "Object" | "java.lang.Object") {
            continue;
        }
        let (qualified, declaration) = binary_parent(db, context, &name)?;
        if !seen.insert(qualified) {
            continue;
        }
        pending.extend(
            declaration
                .extends
                .iter()
                .chain(&declaration.implements)
                .map(|n| (context, n.clone())),
        );
        declarations.push(declaration);
    }
    Some(declarations)
}

fn functional_interface(
    db: &dyn SourceDatabase,
    class: ClassId,
    bases: &[ClassId],
) -> Option<bool> {
    let mut methods = Vec::new();
    for owner in std::iter::once(&class).chain(bases) {
        let declaration = class_members(db, *owner);
        for method in &declaration.methods {
            if method.constructor
                || has(&method.modifiers, "static")
                || has(&method.modifiers, "private")
                || !abstract_method(declaration, method)
                || object_method(method)
            {
                continue;
            }
            let signature = MethodSignature::in_class(db, class, *owner, method)?;
            let overridden = std::iter::once(&class).chain(bases).any(|derived| {
                *derived != *owner
                    && is_subtype(db, *derived, *owner)
                    && class_members(db, *derived).methods.iter().any(|candidate| {
                        candidate.name == method.name
                            && !abstract_method(class_members(db, *derived), candidate)
                            && !has(&candidate.modifiers, "static")
                            && !has(&candidate.modifiers, "private")
                            && MethodSignature::in_class(db, class, *derived, candidate)
                                .is_some_and(|s| s.subsignature_of(&signature))
                    })
            });
            if !overridden {
                methods.push((method, signature));
            }
        }
    }
    Some(methods.iter().any(|(method, signature)| {
        methods.iter().all(|(other, other_signature)| {
            method.name == other.name && signature.subsignature_of(other_signature)
        })
    }))
}

fn transitively_overrides(
    db: &dyn SourceDatabase,
    class: ClassId,
    candidate_owner: ClassId,
    candidate: &MethodDeclShape,
    owner: ClassId,
    method: &MethodDeclShape,
) -> bool {
    // After substitution, concrete and abstract overloads inherited from
    // the same base can become override-equivalent (JLS 8.4.8.4).
    if candidate_owner == owner {
        return true;
    }
    let mut stack = vec![(candidate_owner, candidate)];
    let mut seen = FxHashSet::default();
    while let Some((current, implementation)) = stack.pop() {
        if !seen.insert((current, std::ptr::from_ref(implementation))) {
            continue;
        }
        let Some(signature) = MethodSignature::in_class(db, class, current, implementation) else {
            continue;
        };
        for base in parents(db, current).0 {
            if !is_subtype(db, base, owner) {
                continue;
            }
            for declaration in &class_members(db, base).methods {
                if declaration.name != method.name
                    || has(&declaration.modifiers, "static")
                    || !(inherited(db, current, base, declaration)
                        || !has(&declaration.modifiers, "private")
                            && file_decl_shape(db, current.file(db)).package
                                == file_decl_shape(db, base.file(db)).package)
                    || !MethodSignature::in_class(db, class, base, declaration)
                        .is_some_and(|other| signature.subsignature_of(&other))
                {
                    continue;
                }
                if base == owner && std::ptr::eq(declaration, method) {
                    return true;
                }
                stack.push((base, declaration));
            }
        }
    }
    false
}

fn inherited(
    db: &dyn SourceDatabase,
    class: ClassId,
    owner: ClassId,
    method: &MethodDeclShape,
) -> bool {
    !(method.constructor
        || has(&method.modifiers, "private")
        || class_members(db, owner).kind == TypeKind::Interface && has(&method.modifiers, "static"))
        && (class_members(db, owner).kind == TypeKind::Interface
            || has(&method.modifiers, "public")
            || has(&method.modifiers, "protected")
            || super::package_inherited(db, class, owner))
}

impl Check<'_> {
    pub(super) fn interface_methods(&mut self, root: &SyntaxNode) {
        self.qualified_interface_supers(root);
        self.functional_clone_targets(root);
        self.static_interface_calls(root);
        self.anonymous_override_throws(root);
        let db = self.db;
        let map = file_source_map(db, self.file);
        for (index, span) in map.type_spans.iter().enumerate() {
            let class = ClassId::new(db, self.file, ordinal(index));
            let ty = class_members(db, class);
            let (bases, complete) = parents(db, class);
            self.cyclic_member_scope(class, ty, span.name_range);
            self.functional_annotation(root, class, ty, &bases, complete, span);
            for (method, location) in ty.methods.iter().zip(&map.method_spans[index]) {
                if method.constructor || ty.kind == TypeKind::Annotation {
                    continue;
                }
                self.method_restrictions(class, ty, method, location.name_range);
                let shape = file_decl_shape(db, self.file);
                let override_shadowed = shape.types.iter().any(|t| t.name == "Override")
                    || shape.imports.iter().any(|i| {
                        !i.is_static
                            && !i.wildcard
                            && i.path.ends_with(".Override")
                            && i.path != "java.lang.Override"
                    });
                if complete
                    && method.annotations.iter().any(|a| {
                        let name = a.trim_start_matches('@').split('(').next().unwrap_or("");
                        name == "java.lang.Override" || (name == "Override" && !override_shadowed)
                    })
                    && (has(&method.modifiers, "static")
                        || !self.overrides_member(class, method, &bases))
                {
                    let declaration = location.full_range.to_usize_range();
                    let annotation = root
                        .descendants()
                        .filter(|n| n.kind() == K::Annotation)
                        .find(|n| {
                            let range = n.text_range().to_usize_range();
                            declaration.start <= range.start
                                && range.end <= declaration.end
                                && n.children()
                                    .find(|c| c.kind() == K::QualifiedName)
                                    .is_some_and(|name| {
                                        let text =
                                            name.to_full_string().replace(char::is_whitespace, "");
                                        text == "java.lang.Override"
                                            || (text == "Override" && !override_shadowed)
                                    })
                        });
                    let range = annotation
                        .and_then(|a| a.first_token())
                        .map_or(location.name_range, |t| t.text_range());
                    self.emit(
                        "semantic/invalid-override",
                        format!(
                            "method {} does not override a supertype method",
                            method.name
                        ),
                        range,
                    );
                }
            }
            if matches!(ty.kind, TypeKind::Class | TypeKind::Record)
                && !has(&ty.modifiers, "abstract")
            {
                if complete {
                    self.missing_implementation(class, ty, &bases, span.name_range);
                } else {
                    self.binary_abstract_methods(class, ty, &bases, span.name_range);
                }
            }
        }
    }

    fn cyclic_member_scope(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        span: jux_base::Utf8Range,
    ) {
        let db = self.db;
        let mut stack = vec![(class, false)];
        let mut seen = FxHashSet::default();
        while let Some((current, nested)) = stack.pop() {
            if !seen.insert((current, nested)) {
                continue;
            }
            let declaration = class_members(db, current);
            if let Some(parent) = declaration.parent {
                let enclosing = ClassId::new(db, current.file(db), parent);
                if enclosing == class {
                    self.emit(
                        "semantic/cyclic-inheritance",
                        format!("cyclic inheritance involving {}", ty.name),
                        span,
                    );
                    return;
                }
                stack.push((enclosing, true));
            }
            for name in declaration.extends.iter().chain(&declaration.implements) {
                let name = name.split('<').next().unwrap_or(name).trim();
                let parent = jux_hir::header_type(db, current, name).or_else(|| {
                    name.split_once('.')
                        .filter(|(head, _)| *head == declaration.name)
                        .and_then(|_| resolve_in_class(db, current, name))
                });
                if let Some(parent) = parent {
                    if parent == class && nested {
                        self.emit(
                            "semantic/cyclic-inheritance",
                            format!("cyclic inheritance involving {}", ty.name),
                            span,
                        );
                        return;
                    }
                    stack.push((parent, nested));
                }
            }
        }
    }

    fn functional_annotation(
        &mut self,
        root: &SyntaxNode,
        class: ClassId,
        ty: &TypeDeclShape,
        bases: &[ClassId],
        complete: bool,
        span: &jux_stub::DeclSpan,
    ) {
        let shape = file_decl_shape(self.db, self.file);
        let shadowed = shape.types.iter().any(|t| t.name == "FunctionalInterface")
            || shape.imports.iter().any(|i| {
                !i.is_static
                    && !i.wildcard
                    && i.path.ends_with(".FunctionalInterface")
                    && i.path != "java.lang.FunctionalInterface"
            });
        let is_annotation = |name: &str| {
            name == "java.lang.FunctionalInterface" || (name == "FunctionalInterface" && !shadowed)
        };
        if !ty
            .annotations
            .iter()
            .any(|a| is_annotation(a.trim_start_matches('@').split('(').next().unwrap_or("")))
        {
            return;
        }
        if ty.kind == TypeKind::Interface
            && (!complete || functional_interface(self.db, class, bases) != Some(false))
        {
            return;
        }
        let full = span.full_range.to_usize_range();
        let name_start = span.name_range.to_usize_range().start;
        let annotation = root
            .descendants()
            .filter(|n| n.kind() == K::Annotation)
            .find(|n| {
                let range = n.text_range().to_usize_range();
                range.start >= full.start
                    && range.end <= name_start
                    && n.children()
                        .find(|c| c.kind() == K::QualifiedName)
                        .is_some_and(|q| {
                            is_annotation(&q.to_full_string().replace(char::is_whitespace, ""))
                        })
            });
        let range = annotation
            .and_then(|a| a.first_token())
            .map_or(span.name_range, |t| t.text_range());
        self.emit(
            "semantic/invalid-functional-interface",
            format!("{} is not a functional interface", ty.name),
            range,
        );
    }

    fn enclosing_class(&self, node: &SyntaxNode) -> Option<ClassId> {
        let scope = node.ancestors().find(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::InterfaceDecl | K::RecordDecl | K::EnumDecl
            )
        })?;
        let name = scope.child_tokens().find(|t| t.kind() == K::Ident)?;
        let map = file_source_map(self.db, self.file);
        let index = map
            .type_spans
            .iter()
            .position(|s| s.name_range == name.text_range())?;
        Some(ClassId::new(self.db, self.file, ordinal(index)))
    }

    fn anonymous_override_throws(&mut self, root: &SyntaxNode) {
        let db = self.db;
        for creation in root.descendants().filter(|n| n.kind() == K::NewExpr) {
            let Some(body) = creation.children().find(|n| n.kind() == K::ClassBody) else {
                continue;
            };
            let Some(base_type) = creation.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let Some(class) = self.enclosing_class(&creation) else {
                continue;
            };
            let type_name = base_type.to_full_string().replace(char::is_whitespace, "");
            let raw_name = type_name.split('<').next().unwrap_or(&type_name);
            let source = resolve_in_class(db, class, raw_name);
            let binary = if source.is_none() {
                binary_parent(db, class, raw_name)
            } else {
                None
            };
            let Some(base) = source
                .map(|id| class_members(db, id))
                .or_else(|| binary.as_ref().map(|(_, ty)| ty.as_ref()))
            else {
                continue;
            };
            let args: Vec<_> = base_type
                .descendants()
                .find(|n| n.kind() == K::TypeArgList)
                .map(|args| {
                    args.children()
                        .map(|arg| arg.to_full_string().replace(char::is_whitespace, ""))
                        .collect()
                })
                .unwrap_or_default();
            self.anonymous_method_throws(class, base, &args, &body);
        }
    }

    fn anonymous_method_throws(
        &mut self,
        class: ClassId,
        base: &TypeDeclShape,
        args: &[String],
        body: &SyntaxNode,
    ) {
        let db = self.db;
        for method in body.children().filter(|n| n.kind() == K::MethodDecl) {
            let Some(method_name) = method.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(params) = method.children().find(|n| n.kind() == K::ParamList) else {
                continue;
            };
            let params: Vec<_> = params.children().filter(|n| n.kind() == K::Param).collect();
            let candidates: Vec<_> = base
                .methods
                .iter()
                .filter(|m| m.name == method_name.text() && m.params.len() == params.len())
                .collect();
            if candidates.len() != 1 {
                continue;
            }
            let inherited = candidates[0];
            if !inherited.throws.is_empty()
                || has(&inherited.modifiers, "static")
                || has(&inherited.modifiers, "private")
            {
                continue;
            }
            let matches = params
                .iter()
                .zip(&inherited.params)
                .all(|(actual, expected)| {
                    let Some(ty) = actual.children().find(|n| {
                        matches!(n.kind(), K::ClassType | K::PrimitiveType | K::ArrayType)
                    }) else {
                        return false;
                    };
                    let actual = ty.to_full_string().replace(char::is_whitespace, "");
                    let expected = base
                        .type_params
                        .iter()
                        .position(|p| p.split_whitespace().next() == Some(expected.ty.as_str()))
                        .and_then(|i| args.get(i))
                        .map_or(expected.ty.as_str(), String::as_str);
                    simple(&actual) == simple(expected)
                });
            if !matches {
                continue;
            }
            if method
                .children()
                .find(|n| n.kind() == K::ThrowsClause)
                .is_some_and(|clause| {
                    clause
                        .children()
                        .filter(|n| n.kind() == K::ClassType)
                        .any(|n| {
                            checked_exception(
                                db,
                                class,
                                &n.to_full_string().replace(char::is_whitespace, ""),
                            )
                        })
                })
            {
                self.emit(
                    "semantic/override-throws",
                    format!(
                        "{} cannot add a checked exception to the inherited method",
                        method_name.text()
                    ),
                    method_name.text_range(),
                );
            }
        }
    }

    fn class_for_type(&self, node: &SyntaxNode) -> Option<ClassId> {
        let name = node.child_tokens().find(|t| t.kind() == K::Ident)?;
        let map = file_source_map(self.db, self.file);
        let index = map
            .type_spans
            .iter()
            .position(|span| span.name_range == name.text_range())?;
        Some(ClassId::new(self.db, self.file, ordinal(index)))
    }

    fn resolve_receiver_type(&self, class: ClassId, text: &str) -> ReceiverType {
        let raw = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let raw = raw.split('<').next().unwrap_or(&raw);
        if raw.is_empty() || matches!(raw, "var" | "void") {
            return ReceiverType::Shadowed;
        }
        if matches!(
            raw,
            "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
        ) {
            return ReceiverType::Shadowed;
        }
        if let Some(owner) = resolve_in_class(self.db, class, raw) {
            return ReceiverType::Source(owner);
        }
        if let Some((_, shape)) = binary_parent(self.db, class, raw) {
            return ReceiverType::Binary(shape);
        }
        ReceiverType::Shadowed
    }

    #[expect(
        clippy::too_many_lines,
        reason = "lexical receiver lookup handles each binding scope in source order"
    )]
    fn receiver_declaration(
        &self,
        call: &SyntaxNode,
        receiver_name: &str,
        class: ClassId,
    ) -> Option<ReceiverType> {
        let position = call.text_range().start();
        let type_of = |node: &SyntaxNode| {
            node.children()
                .find(|n| matches!(n.kind(), K::ClassType | K::PrimitiveType | K::VarType))
                .map_or_else(
                    || ReceiverType::Shadowed,
                    |ty| self.resolve_receiver_type(class, &ty.to_full_string()),
                )
        };
        for ancestor in call.ancestors() {
            match ancestor.kind() {
                K::Block => {
                    let mut found: Option<(jux_base::Utf8Offset, SyntaxNode)> = None;
                    for local in ancestor
                        .children()
                        .filter(|n| n.kind() == K::LocalVarDeclStmt)
                    {
                        for var in local.children().filter(|n| n.kind() == K::VarDeclarator) {
                            let start = var.text_range().start();
                            if start < position
                                && var
                                    .child_tokens()
                                    .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                                && found.as_ref().is_none_or(|(last, _)| start >= *last)
                            {
                                found = Some((start, local.clone()));
                            }
                        }
                    }
                    if let Some((_, declaration)) = found {
                        return Some(type_of(&declaration));
                    }
                }
                K::CatchClause => {
                    if let Some(param) = ancestor.children().find(|n| {
                        n.kind() == K::CatchParam
                            && n.child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                    }) {
                        return Some(type_of(&param));
                    }
                }
                K::ForStmt => {
                    if let Some(init) = ancestor.children().find(|n| n.kind() == K::ForInit)
                        && init.descendants().any(|n| {
                            n.kind() == K::VarDeclarator
                                && n.text_range().start() < position
                                && n.child_tokens()
                                    .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                        })
                    {
                        return Some(type_of(&init));
                    }
                }
                K::EnhancedForStmt => {
                    if ancestor
                        .child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                    {
                        return Some(type_of(&ancestor));
                    }
                }
                K::LambdaExpr => {
                    if let Some(param) = ancestor
                        .children()
                        .filter(|n| n.kind() == K::LambdaParamList)
                        .flat_map(|list| list.children().filter(|n| n.kind() == K::LambdaParam))
                        .find(|param| {
                            param
                                .child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                                && param
                                    .child_tokens()
                                    .filter(|t| t.kind() == K::Ident)
                                    .count()
                                    == 1
                        })
                    {
                        return Some(type_of(&param));
                    }
                }
                K::MethodDecl | K::ConstructorDecl => {
                    if let Some(param) = ancestor
                        .children()
                        .find(|n| n.kind() == K::ParamList)
                        .into_iter()
                        .flat_map(|list| list.children().filter(|n| n.kind() == K::Param))
                        .find(|param| {
                            param
                                .child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == receiver_name)
                        })
                    {
                        return Some(type_of(&param));
                    }
                }
                K::ClassBody => {
                    let Some(owner) = ancestor.parent().and_then(|n| self.class_for_type(&n))
                    else {
                        continue;
                    };
                    let shape = class_members(self.db, owner);
                    if let Some(field) = shape.fields.iter().find(|f| f.name == receiver_name) {
                        return Some(self.resolve_receiver_type(owner, &field.ty));
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn static_interface_violation(shape: &TypeDeclShape, name: &str, arity: usize) -> bool {
        if shape.kind != TypeKind::Interface {
            return false;
        }
        let mut methods = shape
            .methods
            .iter()
            .filter(|method| method.name == name && method.params.len() == arity);
        let mut found = false;
        for method in methods.by_ref() {
            found = true;
            if !has(&method.modifiers, "static") {
                return false;
            }
        }
        found
    }

    fn static_interface_calls(&mut self, root: &SyntaxNode) {
        for call in root.descendants().filter(|n| n.kind() == K::CallExpr) {
            let Some(access) = call.children().find(|n| n.kind() == K::FieldAccessExpr) else {
                continue;
            };
            let Some(receiver) = access.children().find(|n| n.kind() == K::NameExpr) else {
                continue;
            };
            let Some(receiver_name) = receiver.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(method_name) = access.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(args) = call.children().find(|n| n.kind() == K::ArgList) else {
                continue;
            };
            let Some(class) = self.enclosing_class(&call) else {
                continue;
            };
            let Some(declaration) = self.receiver_declaration(&call, receiver_name.text(), class)
            else {
                continue;
            };
            let arity = args.children().count();
            let violation = match declaration {
                ReceiverType::Source(owner) => Self::static_interface_violation(
                    class_members(self.db, owner),
                    method_name.text(),
                    arity,
                ),
                ReceiverType::Binary(shape) => {
                    Self::static_interface_violation(&shape, method_name.text(), arity)
                }
                ReceiverType::Shadowed => false,
            };
            if violation {
                self.emit(
                    "semantic/static-interface-instance-call",
                    "static interface methods must be called through the interface type",
                    method_name.text_range(),
                );
            }
        }
    }

    fn functional_clone_targets(&mut self, root: &SyntaxNode) {
        let db = self.db;
        for var in root.descendants().filter(|n| n.kind() == K::VarDeclarator) {
            let Some(expr) = var
                .children()
                .find(|n| matches!(n.kind(), K::LambdaExpr | K::MethodRefExpr))
            else {
                continue;
            };
            let Some(declaration) = var.parent() else {
                continue;
            };
            if !matches!(declaration.kind(), K::FieldDecl | K::LocalVarDeclStmt) {
                continue;
            }
            let Some(ty) = declaration.children().find(|n| n.kind() == K::ClassType) else {
                continue;
            };
            let Some(class) = self.enclosing_class(&var) else {
                continue;
            };
            let type_name = ty.to_full_string().replace(char::is_whitespace, "");
            let Some(target) =
                resolve_in_class(db, class, type_name.split('<').next().unwrap_or(&type_name))
            else {
                continue;
            };
            if class_members(db, target).kind != TypeKind::Interface {
                continue;
            }
            let (bases, _) = parents(db, target);
            let conflict = std::iter::once(&target).chain(&bases).any(|owner| {
                class_members(db, *owner).methods.iter().any(|m| {
                    m.name == "clone"
                        && m.params.is_empty()
                        && has(&m.modifiers, "default")
                        && !has(&m.modifiers, "static")
                        && !has(&m.modifiers, "private")
                        && !std::iter::once(&target).chain(&bases).any(|derived| {
                            *derived != *owner
                                && is_subtype(db, *derived, *owner)
                                && class_members(db, *derived).methods.iter().any(|candidate| {
                                    candidate.name == "clone"
                                        && candidate.params.is_empty()
                                        && !has(&candidate.modifiers, "static")
                                        && !has(&candidate.modifiers, "private")
                                })
                        })
                })
            });
            if conflict {
                let span = expr
                    .first_token()
                    .map_or(expr.text_range(), |t| t.text_range());
                self.emit("semantic/functional-object-access", "the functional implementation cannot inherit a public clone method from Object", span);
            }
        }
    }

    fn qualified_interface_supers(&mut self, root: &SyntaxNode) {
        let db = self.db;
        let map = file_source_map(db, self.file);
        for node in root.descendants().filter(|n| n.kind() == K::SuperExpr) {
            let Some(qualifier) = node.children().next() else {
                continue;
            };
            let Some(token) = qualifier.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(decl) = node.ancestors().find(|n| {
                matches!(
                    n.kind(),
                    K::ClassDecl | K::InterfaceDecl | K::EnumDecl | K::RecordDecl
                )
            }) else {
                continue;
            };
            let Some(name) = decl.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(index) = map
                .type_spans
                .iter()
                .position(|s| s.name_range == name.text_range())
            else {
                continue;
            };
            let class = ClassId::new(db, self.file, ordinal(index));
            let Some(target) = resolve_in_class(db, class, token.text()) else {
                continue;
            };
            if class_members(db, target).kind != TypeKind::Interface {
                continue;
            }
            let ty = class_members(db, class);
            let direct: Vec<_> = ty
                .extends
                .iter()
                .chain(&ty.implements)
                .filter_map(|name| {
                    resolve_in_class(db, class, name.split('<').next().unwrap_or(name).trim())
                })
                .collect();
            if !direct.contains(&target)
                || direct
                    .iter()
                    .any(|other| *other != target && is_subtype(db, *other, target))
            {
                self.emit(
                    "semantic/illegal-interface-super",
                    "qualified super must name a non-redundant direct superinterface",
                    token.text_range(),
                );
                continue;
            }
            self.default_super_call(&node, class, target, &direct);
        }
    }
    fn default_super_call(
        &mut self,
        node: &SyntaxNode,
        class: ClassId,
        target: ClassId,
        direct: &[ClassId],
    ) {
        let db = self.db;
        let Some(access) = node.parent().filter(|n| n.kind() == K::FieldAccessExpr) else {
            return;
        };
        let Some(method_name) = access.child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let Some(args) = access
            .parent()
            .filter(|n| n.kind() == K::CallExpr)
            .and_then(|n| n.children().find(|n| n.kind() == K::ArgList))
        else {
            return;
        };
        let arity = args.children().count();
        let (ancestors, _) = parents(db, target);
        let method_text = method_name.text();
        let methods: Vec<_> = std::iter::once(&target)
            .chain(&ancestors)
            .flat_map(|owner| {
                class_members(db, *owner)
                    .methods
                    .iter()
                    .filter(move |m| m.name == method_text && m.params.len() == arity)
                    .map(move |m| (*owner, m))
            })
            .collect();
        if methods.len() != 1 {
            return;
        }
        let (owner, method) = methods[0];
        if abstract_method(class_members(db, owner), method)
            || has(&method.modifiers, "static")
            || has(&method.modifiers, "private")
        {
            self.emit(
                "semantic/illegal-interface-super",
                "qualified super must invoke an inherited default method",
                method_name.text_range(),
            );
            return;
        }
        let overridden = methods.iter().any(|(owner, method)| {
            let Some(sig) = MethodSignature::in_class(db, class, *owner, method) else {
                return false;
            };
            direct
                .iter()
                .filter(|other| **other != target)
                .any(|other| {
                    let (other_bases, _) = parents(db, *other);
                    std::iter::once(other).chain(&other_bases).any(|derived| {
                        *derived != *owner
                            && is_subtype(db, *derived, *owner)
                            && class_members(db, *derived).methods.iter().any(|m| {
                                m.name == method.name
                                    && !has(&m.modifiers, "static")
                                    && !has(&m.modifiers, "private")
                                    && MethodSignature::in_class(db, class, *derived, m)
                                        .is_some_and(|s| s.subsignature_of(&sig))
                            })
                    })
                })
        });
        if overridden {
            self.emit(
                "semantic/illegal-interface-super",
                "a more specific superinterface overrides this default method",
                method_name.text_range(),
            );
        }
    }

    fn method_restrictions(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        method: &MethodDeclShape,
        span: jux_base::Utf8Range,
    ) {
        let flags = &method.modifiers;
        let interface = ty.kind == TypeKind::Interface;
        let abstract_ = abstract_method(ty, method);
        if interface
            && has(flags, "private")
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
                "private interface methods require Java 9 or later",
                span,
            );
        }
        let forbidden = if interface {
            ["protected", "final", "native", "synchronized"]
                .into_iter()
                .find(|f| has(flags, f))
        } else if has(flags, "default") {
            Some("default")
        } else {
            None
        };
        if let Some(flag) = forbidden {
            self.emit(
                "semantic/method-modifier",
                format!("modifier {flag} is not allowed on this method"),
                span,
            );
        }
        let incompatible = (has(flags, "public") && has(flags, "private"))
            || (has(flags, "abstract")
                && [
                    "private",
                    "static",
                    "final",
                    "native",
                    "synchronized",
                    "default",
                ]
                .into_iter()
                .any(|f| has(flags, f)))
            || (has(flags, "default") && (has(flags, "private") || has(flags, "static")));
        if incompatible {
            self.emit(
                "semantic/method-modifier",
                "incompatible method modifiers",
                span,
            );
        }
        if method.body.is_some() && (abstract_ || has(flags, "native")) {
            self.emit(
                "semantic/method-body",
                "abstract or native method cannot have a body",
                span,
            );
        } else if method.body.is_none() && !abstract_ && !has(flags, "native") {
            self.emit(
                "semantic/method-body",
                "method must have a body or be abstract",
                span,
            );
        }
        self.object_overrides(class, method, span);
    }
    fn object_overrides(
        &mut self,
        class: ClassId,
        method: &MethodDeclShape,
        span: jux_base::Utf8Range,
    ) {
        let ty = class_members(self.db, class);
        let flags = &method.modifiers;
        let interface = ty.kind == TypeKind::Interface;
        let abstract_ = abstract_method(ty, method);
        if object_method(method) && !has(flags, "private") {
            let final_object = matches!(
                method.name.as_str(),
                "getClass" | "notify" | "notifyAll" | "wait"
            );
            if final_object || (interface && has(flags, "default") && !has(flags, "static")) {
                self.emit(
                    "semantic/interface-object-method",
                    format!("method {} cannot override this Object method", method.name),
                    span,
                );
            } else if interface
                && !has(flags, "static")
                && method
                    .throws
                    .iter()
                    .any(|name| checked_exception(self.db, class, name))
            {
                self.emit(
                    "semantic/object-method-throws",
                    format!(
                        "method {} cannot add checked exceptions to an Object method",
                        method.name
                    ),
                    span,
                );
            }
        }
        if abstract_ && !interface && !has(&ty.modifiers, "abstract") && ty.kind == TypeKind::Class
        {
            self.emit(
                "semantic/abstract-method-in-concrete-class",
                format!(
                    "{} declares an abstract method but is not abstract",
                    ty.name
                ),
                span,
            );
        }
    }

    fn overrides_member(
        &self,
        class: ClassId,
        method: &MethodDeclShape,
        bases: &[ClassId],
    ) -> bool {
        if has(&method.modifiers, "private") {
            return false;
        }
        if object_method(method)
            || (class_members(self.db, class).kind != TypeKind::Interface
                && matches!(method.name.as_str(), "clone" | "finalize")
                && method.params.is_empty())
        {
            return true;
        }
        let db = self.db;
        let Some(sig) = MethodSignature::in_class(db, class, class, method) else {
            return true;
        };
        bases.iter().any(|owner| {
            class_members(db, *owner).methods.iter().any(|base| {
                base.name == method.name
                    && inherited(db, class, *owner, base)
                    && !has(&base.modifiers, "static")
                    && MethodSignature::in_class(db, class, *owner, base)
                        .is_some_and(|other| sig.subsignature_of(&other))
            })
        })
    }

    fn binary_abstract_methods(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        bases: &[ClassId],
        span: jux_base::Utf8Range,
    ) {
        let db = self.db;
        let Some(binary) = binary_ancestors(db, class, bases) else {
            return;
        };
        for declaration in &binary {
            for method in &declaration.methods {
                if method.constructor
                    || !has(&method.modifiers, "abstract")
                    || has(&method.modifiers, "static")
                    || has(&method.modifiers, "private")
                    || !method.params.is_empty()
                    || object_method(method)
                {
                    continue;
                }
                let source_implementation = std::iter::once(&class).chain(bases).any(|owner| {
                    let candidate_ty = class_members(db, *owner);
                    candidate_ty.methods.iter().any(|m| {
                        m.name == method.name
                            && m.params.is_empty()
                            && !abstract_method(candidate_ty, m)
                            && !has(&m.modifiers, "static")
                            && !has(&m.modifiers, "private")
                            && (*owner == class || inherited(db, class, *owner, m))
                    })
                });
                let binary_implementation = binary.iter().any(|owner| {
                    owner.methods.iter().any(|m| {
                        m.name == method.name
                            && m.params.is_empty()
                            && !has(&m.modifiers, "abstract")
                            && !has(&m.modifiers, "static")
                            && !has(&m.modifiers, "private")
                    })
                });
                if !source_implementation && !binary_implementation {
                    self.emit(
                        "semantic/missing-abstract-implementation",
                        format!(
                            "{} does not implement abstract method {}",
                            ty.name, method.name
                        ),
                        span,
                    );
                    return;
                }
            }
        }
    }

    fn missing_implementation(
        &mut self,
        class: ClassId,
        ty: &TypeDeclShape,
        bases: &[ClassId],
        span: jux_base::Utf8Range,
    ) {
        let db = self.db;
        for owner in std::iter::once(&class).chain(bases) {
            let declaration = class_members(db, *owner);
            for method in &declaration.methods {
                if !abstract_method(declaration, method)
                    || method.constructor
                    || has(&method.modifiers, "static")
                    || (declaration.kind == TypeKind::Interface && object_method(method))
                {
                    continue;
                }
                let Some(required) = MethodSignature::in_class(db, class, *owner, method) else {
                    continue;
                };
                let implemented = std::iter::once(&class).chain(bases).any(|candidate_owner| {
                    let candidate_ty = class_members(db, *candidate_owner);
                    candidate_ty.methods.iter().any(|candidate| {
                        candidate.name == method.name
                            && !abstract_method(candidate_ty, candidate)
                            && !has(&candidate.modifiers, "static")
                            && !has(&candidate.modifiers, "private")
                            && (declaration.kind == TypeKind::Interface
                                && candidate_ty.kind != TypeKind::Interface
                                || transitively_overrides(
                                    db,
                                    class,
                                    *candidate_owner,
                                    candidate,
                                    *owner,
                                    method,
                                ))
                            && (*candidate_owner == class
                                || inherited(db, class, *candidate_owner, candidate)
                                || declaration.kind != TypeKind::Interface
                                    && is_subtype(db, *candidate_owner, *owner))
                            && (is_subtype(db, *candidate_owner, *owner)
                                || (declaration.kind == TypeKind::Interface
                                    && candidate_ty.kind != TypeKind::Interface))
                            && (MethodSignature::in_class(db, class, *candidate_owner, candidate)
                                .is_some_and(|sig| sig.subsignature_of(&required))
                                || (candidate_ty.kind != TypeKind::Interface
                                    && is_subtype(db, *candidate_owner, *owner)
                                    && MethodSignature::in_class(
                                        db,
                                        *candidate_owner,
                                        *candidate_owner,
                                        candidate,
                                    )
                                    .zip(MethodSignature::in_class(
                                        db,
                                        *candidate_owner,
                                        *owner,
                                        method,
                                    ))
                                    .is_some_and(
                                        |(implementation, requirement)| {
                                            implementation.subsignature_of(&requirement)
                                        },
                                    )))
                    })
                });
                if !implemented {
                    self.emit(
                        "semantic/missing-abstract-implementation",
                        format!(
                            "{} does not implement abstract method {}",
                            ty.name, method.name
                        ),
                        span,
                    );
                    return;
                }
            }
        }
    }
}

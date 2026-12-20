//! Import scope and inherited member lookup.

use std::sync::Arc;

use super::{Check, has};
use jux_augment::class_members;
use jux_db::{SourceDatabase, SourceFile, file_decl_shape, file_source_map};
use jux_hir::{ClassId, binary_declaration, bytecode_class_data, resolve_class, resolve_in_class};
use jux_stub::{TypeDeclShape, TypeKind};
use jux_syntax::{SyntaxKind as K, SyntaxNode};
use rustc_hash::FxHashSet;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Owner {
    Source(ClassId),
    Binary(String),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Member {
    owner: Owner,
    signature: Vec<String>,
}

#[derive(Clone, Copy)]
enum MemberKind {
    StaticMethod,
    StaticField,
    Field,
}

struct Lookup<'a> {
    db: &'a dyn SourceDatabase,
    file: SourceFile,
}

impl Lookup<'_> {
    fn resolve(&self, file: SourceFile, context: Option<ClassId>, name: &str) -> Option<Owner> {
        let name = name.split('<').next()?.trim();
        if let Some(id) = context
            .and_then(|id| resolve_in_class(self.db, id, name))
            .or_else(|| resolve_class(self.db, file, name))
        {
            return Some(Owner::Source(id));
        }
        let view = self.file.view(self.db);
        if let Some((binary, _)) = binary_declaration(self.db, view, name) {
            return Some(Owner::Binary(binary));
        }
        let shape = file_decl_shape(self.db, file);
        let package = shape.package.as_deref().unwrap_or("");
        let local = if package.is_empty() {
            name.to_owned()
        } else {
            format!("{package}.{name}")
        };
        if let Some((binary, _)) = binary_declaration(self.db, view, &local) {
            return Some(Owner::Binary(binary));
        }
        for import in &shape.imports {
            let candidate = if import.wildcard {
                format!("{}.{name}", import.path)
            } else if import.path.rsplit('.').next() == Some(name) {
                import.path.clone()
            } else {
                continue;
            };
            if let Some((binary, _)) = binary_declaration(self.db, view, &candidate) {
                return Some(Owner::Binary(binary));
            }
        }
        let lang = format!("java.lang.{name}");
        binary_declaration(self.db, view, &lang).map(|(binary, _)| Owner::Binary(binary))
    }

    fn exact_type(&self, name: &str) -> bool {
        if binary_declaration(self.db, self.file.view(self.db), name).is_some() {
            return true;
        }
        let Some(class) = resolve_class(self.db, self.file, name) else {
            return false;
        };
        let shape = file_decl_shape(self.db, class.file(self.db));
        let mut parts = Vec::new();
        let mut current = Some(class.index(self.db));
        while let Some(index) = current {
            let Some(ty) = shape.types.get(index as usize) else {
                return false;
            };
            parts.push(ty.name.as_str());
            current = ty.parent;
        }
        parts.reverse();
        let mut full = shape.package.clone().unwrap_or_default();
        for part in parts {
            if !full.is_empty() {
                full.push('.');
            }
            full.push_str(part);
        }
        full == name
    }

    fn declaration(&self, owner: &Owner) -> Option<Arc<TypeDeclShape>> {
        match owner {
            Owner::Source(id) => Some(Arc::new(class_members(self.db, *id).clone())),
            Owner::Binary(name) => bytecode_class_data(self.db, self.file.view(self.db), name),
        }
    }

    fn parent(&self, owner: &Owner, name: &str) -> Option<Owner> {
        match owner {
            Owner::Source(id) => self.resolve(id.file(self.db), Some(*id), name),
            Owner::Binary(_) => self.resolve(self.file, None, name),
        }
    }

    fn accessible(&self, owner: &Owner, modifiers: &str, interface: bool) -> bool {
        if has(modifiers, "private") {
            return false;
        }
        if interface || has(modifiers, "public") {
            return true;
        }
        match owner {
            Owner::Source(id) => {
                file_decl_shape(self.db, id.file(self.db)).package
                    == file_decl_shape(self.db, self.file).package
            }
            Owner::Binary(name) => {
                name.rsplit_once('.').map(|(p, _)| p)
                    == file_decl_shape(self.db, self.file).package.as_deref()
            }
        }
    }

    fn members(&self, owner: &Owner, name: &str, method: bool) -> Vec<Member> {
        let mut found = Vec::new();
        let mut seen = FxHashSet::default();
        self.collect(
            owner,
            name,
            if method {
                MemberKind::StaticMethod
            } else {
                MemberKind::StaticField
            },
            false,
            &mut seen,
            &mut found,
        );
        found
    }

    fn inherited_fields(&self, owner: &Owner, name: &str) -> Vec<Member> {
        let mut found = Vec::new();
        let mut seen = FxHashSet::default();
        self.collect(owner, name, MemberKind::Field, false, &mut seen, &mut found);
        found
    }

    fn collect(
        &self,
        owner: &Owner,
        name: &str,
        method: MemberKind,
        inherited: bool,
        seen: &mut FxHashSet<Owner>,
        found: &mut Vec<Member>,
    ) {
        if !seen.insert(owner.clone()) {
            return;
        }
        let Some(ty) = self.declaration(owner) else {
            return;
        };
        let interface = matches!(ty.kind, TypeKind::Interface | TypeKind::Annotation);
        let before = found.len();
        let instance_fields = matches!(method, MemberKind::Field);
        if matches!(method, MemberKind::StaticMethod) {
            for m in &ty.methods {
                if m.name == name
                    && !m.constructor
                    && has(&m.modifiers, "static")
                    && !(inherited && interface)
                    && self.accessible(owner, &m.modifiers, interface)
                {
                    found.push(Member {
                        owner: owner.clone(),
                        signature: m.params.iter().map(|p| p.ty.clone()).collect(),
                    });
                }
            }
        } else {
            for field in &ty.fields {
                if field.name == name
                    && (instance_fields || interface || has(&field.modifiers, "static"))
                    && (self.accessible(owner, &field.modifiers, interface)
                        || instance_fields && inherited && has(&field.modifiers, "protected"))
                {
                    found.push(Member {
                        owner: owner.clone(),
                        signature: Vec::new(),
                    });
                }
            }
            if found.len() != before {
                return;
            }
        }
        for parent in ty.extends.iter().chain(&ty.implements) {
            if let Some(parent) = self.parent(owner, parent) {
                self.collect(&parent, name, method, true, seen, found);
            }
        }
    }

    fn unavailable(&self, owner: Owner, name: &str, method: bool) -> bool {
        let mut pending = vec![(owner, false)];
        let mut seen = FxHashSet::default();
        while let Some((owner, inherited)) = pending.pop() {
            if !seen.insert(owner.clone()) {
                continue;
            }
            let Some(ty) = self.declaration(&owner) else {
                continue;
            };
            let interface = matches!(ty.kind, TypeKind::Interface | TypeKind::Annotation);
            if method {
                if ty.methods.iter().any(|m| {
                    m.name == name
                        && has(&m.modifiers, "static")
                        && ((inherited && interface)
                            || !self.accessible(&owner, &m.modifiers, interface))
                }) {
                    return true;
                }
            } else if ty.fields.iter().any(|f| {
                f.name == name
                    && (interface || has(&f.modifiers, "static"))
                    && !self.accessible(&owner, &f.modifiers, interface)
            }) {
                return true;
            }
            for parent in ty.extends.iter().chain(&ty.implements) {
                if let Some(parent) = self.parent(&owner, parent) {
                    pending.push((parent, true));
                }
            }
        }
        false
    }

    fn imports(&self, name: &str, method: bool) -> (Vec<Member>, bool) {
        let shape = file_decl_shape(self.db, self.file);
        let mut result = Vec::new();
        let mut unavailable = false;
        let single = shape
            .imports
            .iter()
            .any(|i| i.is_static && !i.wildcard && i.path.rsplit('.').next() == Some(name));
        for import in shape.imports.iter().filter(|i| i.is_static) {
            let path = if import.wildcard {
                if single {
                    continue;
                }
                import.path.as_str()
            } else {
                let Some((path, member)) = import.path.rsplit_once('.') else {
                    continue;
                };
                if member != name {
                    continue;
                }
                path
            };
            let Some(owner) = self.resolve(self.file, None, path) else {
                continue;
            };
            unavailable |= self.unavailable(owner.clone(), name, method);
            for member in self.members(&owner, name, method) {
                if !result.contains(&member) {
                    result.push(member);
                }
            }
        }
        (result, unavailable)
    }
}

fn enclosing_class(
    db: &dyn SourceDatabase,
    file: SourceFile,
    node: &SyntaxNode,
) -> Option<ClassId> {
    file_source_map(db, file)
        .type_spans
        .iter()
        .enumerate()
        .filter(|(_, span)| span.full_range.contains_range(node.text_range()))
        .min_by_key(|(_, span)| span.full_range.len())
        .and_then(|(i, _)| u32::try_from(i).ok())
        .map(|i| ClassId::new(db, file, i))
}

fn local_name(node: &SyntaxNode, name: &str) -> bool {
    node.ancestors()
        .find(|n| {
            matches!(
                n.kind(),
                K::MethodDecl | K::ConstructorDecl | K::InitializerBlock
            )
        })
        .is_some_and(|scope| {
            scope.descendants().any(|n| {
                matches!(n.kind(), K::Param | K::LambdaParam | K::VarDeclarator)
                    && n.text_range().start() < node.text_range().start()
                    && n.child_tokens()
                        .any(|t| t.kind() == K::Ident && t.text() == name)
            })
        })
}

fn call(node: &SyntaxNode) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == K::CallExpr && p.children().next().is_some_and(|c| c == *node))
}

impl Check<'_> {
    pub(super) fn qualified_creation_type(&self, node: &SyntaxNode, name: &str) -> bool {
        let Some(creation) = node.parent().filter(|n| n.kind() == K::NewExpr) else {
            return false;
        };
        if !creation.child_tokens().any(|token| token.kind() == K::Dot) {
            return false;
        }
        let Some(receiver) = creation.children().next().filter(|n| *n != *node) else {
            return false;
        };
        let db = self.db;
        let file = self.file;
        let lookup = Lookup { db, file };
        let map = file_source_map(db, file);
        for (index, anchor) in map.body_anchors.iter().enumerate() {
            let body = jux_hir::BodyId::new(db, file, super::ordinal(index));
            let root = &jux_hir::lower_body_hir(db, body).root;
            if !crate::absolute(root.text_range(), anchor.base)
                .contains_range(receiver.text_range())
            {
                continue;
            }
            let facts = jux_types::infer_body(db, body);
            let Some((_, ty, _)) = facts.expr_types.iter().find(|(range, _, _)| {
                crate::absolute(*range, anchor.base) == receiver.text_range()
            }) else {
                continue;
            };
            let Some(owner) = lookup.resolve(file, Some(ClassId::new(db, file, anchor.owner)), ty)
            else {
                return false;
            };
            let mut pending = vec![owner];
            let mut seen = FxHashSet::default();
            while let Some(owner) = pending.pop() {
                if !seen.insert(owner.clone()) {
                    continue;
                }
                match &owner {
                    Owner::Source(class) => {
                        let shape = file_decl_shape(db, class.file(db));
                        if shape
                            .types
                            .iter()
                            .any(|ty| ty.parent == Some(class.index(db)) && ty.name == name)
                        {
                            return true;
                        }
                    }
                    Owner::Binary(base) => {
                        if bytecode_class_data(db, file.view(db), &format!("{base}${name}"))
                            .is_some_and(|ty| !has(&ty.modifiers, "private"))
                        {
                            return true;
                        }
                    }
                }
                if let Some(decl) = lookup.declaration(&owner) {
                    pending.extend(
                        decl.extends
                            .iter()
                            .chain(&decl.implements)
                            .filter_map(|parent| lookup.parent(&owner, parent)),
                    );
                }
            }
            return false;
        }
        false
    }

    pub(super) fn import_lookup(&mut self, root: &SyntaxNode) {
        self.import_package_clashes(root);
        self.unnamed_package_imports(root);
        self.missing_on_demand_imports(root);
        self.unqualified_on_demand(root);
        self.import_through_local_type(root);
        for node in root.descendants() {
            match node.kind() {
                K::NameExpr => self.import_name(&node),
                K::FieldAccessExpr => self.qualified_field(&node),
                K::ClassType if !self.header_type_scope(&node) => {
                    self.inaccessible_imported_type(&node);
                }
                _ => {}
            }
        }
        self.qualified_cycles();
    }

    fn import_name(&mut self, node: &SyntaxNode) {
        let Some(token) = node.first_token().filter(|t| t.kind() == K::Ident) else {
            return;
        };
        let name = token.text();
        let method = call(node);
        if !method && local_name(node, name) {
            return;
        }
        let lookup = Lookup {
            db: self.db,
            file: self.file,
        };
        if let Some(class) = enclosing_class(self.db, self.file, node) {
            let ty = class_members(self.db, class);
            if (method && ty.methods.iter().any(|m| m.name == name))
                || (!method && ty.fields.iter().any(|f| f.name == name))
            {
                return;
            }
            let inherited = if method {
                lookup.members(&Owner::Source(class), name, true)
            } else {
                lookup.inherited_fields(&Owner::Source(class), name)
            };
            if !inherited.is_empty() {
                if !method && inherited.len() > 1 {
                    self.emit(
                        "semantic/ambiguous-member",
                        format!("reference to {name} is ambiguous"),
                        token.text_range(),
                    );
                }
                return;
            }
        }
        if node.parent().is_some_and(|parent| {
            parent.kind() == K::FieldAccessExpr
                && parent.children().next().is_some_and(|n| n == *node)
        }) && self.ambiguous_imported_type(name)
        {
            self.emit(
                "semantic/ambiguous-type",
                format!("reference to {name} is ambiguous"),
                token.text_range(),
            );
            return;
        }
        let (mut members, known) = lookup.imports(name, method);
        if method
            && let Some(args) = node
                .parent()
                .and_then(|p| p.children().find(|n| n.kind() == K::ArgList))
        {
            let count = args.children().count();
            members.retain(|m| m.signature.len() == count);
        }
        let ambiguous = if method {
            members.iter().enumerate().any(|(i, a)| {
                members[i + 1..]
                    .iter()
                    .any(|b| a.owner != b.owner && a.signature == b.signature)
            })
        } else {
            members.len() > 1
        };
        if ambiguous {
            self.emit(
                "semantic/ambiguous-member",
                format!("reference to {name} is ambiguous"),
                token.text_range(),
            );
        } else if known && members.is_empty() && self.file.view(self.db).config(self.db).complete {
            self.emit(
                "semantic/unresolved-member",
                format!("cannot resolve {name}"),
                token.text_range(),
            );
        }
    }

    fn ambiguous_imported_type(&self, name: &str) -> bool {
        let shape = file_decl_shape(self.db, self.file);
        if resolve_class(self.db, self.file, name).is_some()
            || shape
                .imports
                .iter()
                .any(|i| !i.is_module && !i.wildcard && i.path.rsplit('.').next() == Some(name))
        {
            return false;
        }
        let view = self.file.view(self.db);
        let package = shape.package.as_deref().unwrap_or("");
        let local = if package.is_empty() {
            name.to_owned()
        } else {
            format!("{package}.{name}")
        };
        if bytecode_class_data(self.db, view, &local).is_some() {
            return false;
        }
        let mut candidates = FxHashSet::default();
        for package in shape
            .imports
            .iter()
            .filter(|i| i.wildcard && !i.is_static && !i.is_module)
            .map(|i| i.path.as_str())
            .chain(std::iter::once("java.lang"))
        {
            let candidate = format!("{package}.{name}");
            if resolve_class(self.db, self.file, &candidate).is_some()
                || bytecode_class_data(self.db, view, &candidate).is_some()
            {
                candidates.insert(candidate);
            }
        }
        candidates.len() > 1
    }

    fn qualified_field(&mut self, node: &SyntaxNode) {
        if call(node) {
            return;
        }
        let Some(receiver) = node.children().next().filter(|n| n.kind() == K::NameExpr) else {
            return;
        };
        let Some(head) = receiver.first_token() else {
            return;
        };
        if local_name(&receiver, head.text()) {
            return;
        }
        let Some(field) = node.child_tokens().filter(|t| t.kind() == K::Ident).last() else {
            return;
        };
        let Some(class) = enclosing_class(self.db, self.file, node) else {
            return;
        };
        if class_members(self.db, class)
            .fields
            .iter()
            .any(|f| f.name == head.text())
        {
            return;
        }
        let lookup = Lookup {
            db: self.db,
            file: self.file,
        };
        let Some(owner) = lookup.resolve(self.file, Some(class), head.text()) else {
            return;
        };
        if lookup.members(&owner, field.text(), false).len() > 1 {
            self.emit(
                "semantic/ambiguous-member",
                format!("reference to {} is ambiguous", field.text()),
                field.text_range(),
            );
        }
    }

    // Source lookup stops at a binary base. Continue there for member types
    // inherited from class-path entries, including bases of enclosing classes.
    pub(super) fn inherited_binary_type(
        &self,
        node: &SyntaxNode,
        name: &str,
    ) -> Option<Arc<TypeDeclShape>> {
        let db = self.db;
        let file = self.file;
        let view = file.view(db);
        let shape = file_decl_shape(db, file);
        let lookup = Lookup { db, file };
        let mut pending = Vec::new();
        let mut current = enclosing_class(db, file, node);
        while let Some(class) = current {
            pending.push(Owner::Source(class));
            current = shape.types[class.index(db) as usize]
                .parent
                .map(|idx| ClassId::new(db, file, idx));
        }
        pending.reverse();
        for decl in node
            .ancestors()
            .filter(|n| n.kind() == K::ClassBody)
            .filter_map(|n| n.parent())
        {
            let local = decl
                .parent()
                .is_some_and(|n| n.kind() == K::LocalTypeDeclStmt);
            for ty in decl
                .children()
                .filter(|n| {
                    decl.kind() == K::NewExpr && n.kind() == K::ClassType
                        || local && matches!(n.kind(), K::ExtendsClause | K::ImplementsClause)
                })
                .flat_map(|n| {
                    if n.kind() == K::ClassType {
                        vec![n]
                    } else {
                        n.children().filter(|t| t.kind() == K::ClassType).collect()
                    }
                })
            {
                let name = ty
                    .children()
                    .filter(|n| n.kind() == K::ClassTypeSegment)
                    .filter_map(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
                    .map(|t| t.text().to_owned())
                    .collect::<Vec<_>>()
                    .join(".");
                if let Some(base) = lookup.resolve(file, enclosing_class(db, file, &decl), &name) {
                    pending.push(base);
                }
            }
        }
        let mut seen = FxHashSet::default();
        while let Some(owner) = pending.pop() {
            if !seen.insert(owner.clone()) {
                continue;
            }
            if let Owner::Binary(base) = &owner {
                let mut binary = base.clone();
                let mut found = None;
                for segment in name.split('.') {
                    binary.push('$');
                    binary.push_str(segment);
                    found = bytecode_class_data(db, view, &binary).filter(|member| {
                        member.name == segment
                            && !has(&member.modifiers, "private")
                            && (has(&member.modifiers, "public")
                                || has(&member.modifiers, "protected")
                                || base.rsplit_once('.').map(|(p, _)| p)
                                    == shape.package.as_deref())
                    });
                    if found.is_none() {
                        break;
                    }
                }
                if found.is_some() {
                    return found;
                }
            }
            if let Some(decl) = lookup.declaration(&owner) {
                for parent in decl.extends.iter().chain(&decl.implements) {
                    if let Some(parent) = lookup.parent(&owner, parent) {
                        pending.push(parent);
                    }
                }
            }
        }
        None
    }

    fn header_type_scope(&mut self, node: &SyntaxNode) -> bool {
        let Some(header) = node.ancestors().find(|n| {
            matches!(
                n.kind(),
                K::TypeParamList | K::ExtendsClause | K::ImplementsClause
            )
        }) else {
            return false;
        };
        let Some(owner_node) = header.parent().filter(|n| {
            matches!(
                n.kind(),
                K::ClassDecl | K::InterfaceDecl | K::RecordDecl | K::EnumDecl
            )
        }) else {
            return false;
        };
        let Some(class) = enclosing_class(self.db, self.file, &owner_node) else {
            return false;
        };
        let Some(token) = node
            .children()
            .find(|n| n.kind() == K::ClassTypeSegment)
            .and_then(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
        else {
            return false;
        };
        let name = token.text();
        if super::generics::parameter_in_scope(node, name) {
            return false;
        }
        let shape = file_decl_shape(self.db, self.file);
        let Some(ty) = shape.types.get(class.index(self.db) as usize) else {
            return false;
        };
        if ty.name == name
            || jux_hir::header_type(
                self.db,
                class,
                &node
                    .children()
                    .filter(|n| n.kind() == K::ClassTypeSegment)
                    .filter_map(|n| n.child_tokens().find(|t| t.kind() == K::Ident))
                    .map(|t| t.text().to_owned())
                    .collect::<Vec<_>>()
                    .join("."),
            )
            .is_some()
            || shape
                .imports
                .iter()
                .any(|i| !i.wildcard && i.path.rsplit('.').next() == Some(name))
            || owner_node
                .parent()
                .is_some_and(|n| n.kind() == K::LocalTypeDeclStmt)
        {
            return false;
        }
        let Some(found) = resolve_in_class(self.db, class, name) else {
            return false;
        };
        let decls = file_decl_shape(self.db, found.file(self.db));
        let Some(found_ty) = decls.types.get(found.index(self.db) as usize) else {
            return false;
        };
        if found_ty.parent.is_none() {
            return false;
        }
        if resolve_class(self.db, self.file, name)
            .is_some_and(|id| id != found || !has(&found_ty.modifiers, "private"))
        {
            return false;
        }
        if ty.parent.is_some_and(|parent| {
            resolve_in_class(self.db, ClassId::new(self.db, self.file, parent), name) == Some(found)
        }) {
            return false;
        }
        self.emit(
            "semantic/unresolved-type",
            format!("cannot resolve type {name}"),
            token.text_range(),
        );
        true
    }

    fn inaccessible_imported_type(&mut self, node: &SyntaxNode) {
        let mut segments = node.children().filter(|n| n.kind() == K::ClassTypeSegment);
        let Some(segment) = segments.next() else {
            return;
        };
        if segments.next().is_some() {
            return;
        }
        let Some(token) = segment.child_tokens().find(|t| t.kind() == K::Ident) else {
            return;
        };
        let shape = file_decl_shape(self.db, self.file);
        if super::generics::parameter_in_scope(node, token.text()) {
            return;
        }
        for import in shape.imports.iter().filter(|i| i.wildcard && !i.is_static) {
            let Some(owner) = resolve_class(self.db, self.file, &import.path) else {
                continue;
            };
            let source = file_decl_shape(self.db, owner.file(self.db));
            let Some(owner_ty) = source.types.get(owner.index(self.db) as usize) else {
                continue;
            };
            let Some((index, _)) = source.types.iter().enumerate().find(|(_, ty)| {
                ty.parent == Some(owner.index(self.db))
                    && ty.name == token.text()
                    && has(&ty.modifiers, "private")
            }) else {
                continue;
            };
            let Some(private) = u32::try_from(index)
                .ok()
                .map(|i| ClassId::new(self.db, owner.file(self.db), i))
            else {
                continue;
            };
            if resolve_class(self.db, self.file, token.text()).is_some_and(|id| id != private) {
                continue;
            }
            let in_body = owner.file(self.db) == self.file
                && node.ancestors().any(|n| {
                    n.kind() == K::ClassBody
                        && n.parent().is_some_and(|p| {
                            p.child_tokens()
                                .any(|t| t.kind() == K::Ident && t.text() == owner_ty.name)
                        })
                });
            if !in_body {
                self.emit(
                    "semantic/unresolved-type",
                    format!("cannot resolve type {}", token.text()),
                    token.text_range(),
                );
                return;
            }
        }
    }

    fn import_through_local_type(&mut self, root: &SyntaxNode) {
        if !self.file.view(self.db).config(self.db).complete {
            return;
        }
        let shape = file_decl_shape(self.db, self.file);
        let Some(package) = &shape.package else {
            return;
        };
        for (import, node) in shape
            .imports
            .iter()
            .zip(root.children().filter(|n| n.kind() == K::ImportDecl))
        {
            if import.is_static || import.wildcard {
                continue;
            }
            let clashes = shape
                .top_level_types
                .iter()
                .filter_map(|i| shape.types.get(*i as usize))
                .any(|ty| import.path.starts_with(&format!("{package}.{}.", ty.name)));
            if clashes
                && resolve_class(self.db, self.file, &import.path).is_none()
                && let Some(token) = node
                    .descendants_with_tokens()
                    .filter_map(jux_syntax::SyntaxElement::into_token)
                    .filter(|t| t.kind() == K::Ident)
                    .last()
            {
                self.emit(
                    "semantic/unresolved-import",
                    format!("cannot resolve import {}", import.path),
                    token.text_range(),
                );
            }
        }
    }

    fn unnamed_package_imports(&mut self, root: &SyntaxNode) {
        let shape = file_decl_shape(self.db, self.file);
        for (import, node) in shape
            .imports
            .iter()
            .zip(root.children().filter(|n| n.kind() == K::ImportDecl))
        {
            if !import.is_static
                && !import.is_module
                && !import.wildcard
                && !import.path.contains('.')
                && let Some(token) = node.child_tokens().find(|t| t.kind() == K::Semi)
            {
                self.emit(
                    "semantic/unresolved-import",
                    format!("import {} is not fully qualified", import.path),
                    token.text_range(),
                );
            }
        }
    }

    fn missing_on_demand_imports(&mut self, root: &SyntaxNode) {
        let view = self.file.view(self.db);
        if !view.config(self.db).complete {
            return;
        }
        let shape = file_decl_shape(self.db, self.file);
        for (import, node) in shape
            .imports
            .iter()
            .zip(root.children().filter(|n| n.kind() == K::ImportDecl))
        {
            if import.is_module
                || import.is_static
                || !import.wildcard
                || jux_hir::package_exists(self.db, view, &import.path)
                || resolve_class(self.db, self.file, &import.path).is_some()
                || bytecode_class_data(self.db, view, &import.path).is_some()
            {
                continue;
            }
            if let Some(token) = node.first_token() {
                self.emit(
                    "semantic/unresolved-import",
                    format!("package {} does not exist", import.path),
                    token.text_range(),
                );
            }
        }
    }

    fn unqualified_on_demand(&mut self, root: &SyntaxNode) {
        if !self.file.view(self.db).config(self.db).complete {
            return;
        }
        let shape = file_decl_shape(self.db, self.file);
        let lookup = Lookup {
            db: self.db,
            file: self.file,
        };
        for (import, node) in shape
            .imports
            .iter()
            .zip(root.children().filter(|n| n.kind() == K::ImportDecl))
        {
            if import.is_static || !import.wildcard || import.path.contains('.') {
                continue;
            }
            if lookup.resolve(self.file, None, &import.path).is_some()
                && let Some(token) = node
                    .descendants_with_tokens()
                    .filter_map(jux_syntax::SyntaxElement::into_token)
                    .find(|t| t.kind() == K::Ident)
            {
                self.emit(
                    "semantic/unresolved-import",
                    format!("import {} is not fully qualified", import.path),
                    token.text_range(),
                );
            }
        }
    }

    fn import_package_clashes(&mut self, root: &SyntaxNode) {
        if !self.file.view(self.db).config(self.db).complete {
            return;
        }
        let shape = file_decl_shape(self.db, self.file);
        let Some(package) = &shape.package else {
            return;
        };
        let lookup = Lookup {
            db: self.db,
            file: self.file,
        };
        let mut prefix = String::new();
        for part in package.split('.') {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(part);
            // Types in the unnamed package are not accessible from a named package.
            if prefix.contains('.') && lookup.exact_type(&prefix) {
                if let Some(node) = root.children().find(|n| n.kind() == K::PackageDecl) {
                    self.emit(
                        "semantic/package-type-clash",
                        format!("package {package} clashes with a type"),
                        node.text_range(),
                    );
                }
                break;
            }
        }
    }

    fn qualified_cycles(&mut self) {
        let db = self.db;
        let shape = file_decl_shape(db, self.file);
        let map = file_source_map(db, self.file);
        for (i, ty) in shape.types.iter().enumerate() {
            let Ok(index) = u32::try_from(i) else {
                continue;
            };
            let start = ClassId::new(db, self.file, index);
            let mut pending = vec![start];
            let mut seen = FxHashSet::default();
            let mut cycle = false;
            while let Some(current) = pending.pop() {
                if !seen.insert(current) {
                    continue;
                }
                let decl = class_members(db, current);
                for parent in decl.extends.iter().chain(&decl.implements) {
                    let name = parent.split('<').next().unwrap_or(parent).trim();
                    let head = name.split('.').next().unwrap_or(name);
                    let dependency = if name.contains('.') { head } else { name };
                    if let Some(next) = resolve_in_class(db, current, dependency) {
                        if next == start && current != start && name.contains('.') {
                            cycle = true;
                        }
                        if next != current {
                            pending.push(next);
                        }
                    }
                }
            }
            if cycle {
                self.emit(
                    "semantic/cyclic-inheritance",
                    format!("cyclic inheritance involving {}", ty.name),
                    map.type_spans[i].name_range,
                );
            }
        }
    }
}

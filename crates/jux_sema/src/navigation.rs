//! Presentation queries resolve ordinals against the same revision as inference.

use crate::{AnalysisSession, absolute};
use jux_augment::{TriggerDecl, augmented_class, class_members};
use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_db::{SourceFile, file_decl_shape, file_source_map};
use jux_hir::{
    BodyId, BytecodeId, ClassId, EnumConstantId, FieldId, MethodId, Symbol, TypeParamId,
    binary_declaration, expanded_file, resolve_class, resolve_class_at,
};
use jux_syntax::{
    SyntaxKind, SyntaxNode,
    ast::{AstNode, CallExpr, Expr},
};
use jux_types::{BodyInferenceResult, Nullness, infer_body};

/// Display form of an inferred Java type, including its type arguments.
pub type TypeDisplay = String;
/// Method selected by overload resolution (including virtual source members).
pub type ResolvedMethod = MethodId;
/// Class, field, method, type parameter or binary signature.
pub type ResolvedSymbol = Symbol;

/// A resolved source position or a binary class/member signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationTarget {
    /// An identifier or generating declaration at the current revision.
    Source {
        /// Destination file.
        file: FileId,
        /// Exact identifier bytes.
        range: Utf8Range,
    },
    /// Binary symbols are navigable without manufacturing source coordinates.
    Binary {
        /// Fully qualified class name.
        class_name: String,
        /// Selected member signature, if any.
        signature: Option<String>,
    },
}

impl AnalysisSession<'_> {
    /// Returns the signature of a selected source or synthesized method.
    pub fn method_shape(&self, method: ResolvedMethod) -> &jux_stub::MethodDeclShape {
        &augmented_class(&self.db, method.class(&self.db))
            .declaration
            .methods[method.index(&self.db) as usize]
    }

    /// Returns the generated accessor selected at a call and its backing field.
    pub fn accessor_at(&self, file: FileId, range: Utf8Range) -> Option<NavigationTarget> {
        let method = self.called_method(file, range)?;
        let db = &self.db;
        let class = method.class(db);
        let (_, field) = augmented_class(db, class)
            .accessors
            .iter()
            .find(|(idx, _)| *idx == method.index(db) as usize)?;
        let source = class.file(db);
        let span = file_source_map(db, source)
            .field_spans
            .get(class.index(db) as usize)?
            .get(*field)?;
        Some(NavigationTarget::Source {
            file: source.file_id(db),
            range: span.name_range,
        })
    }

    /// Returns the selected overload when the range names a method call.
    pub fn called_method(&self, file: FileId, range: Utf8Range) -> Option<ResolvedMethod> {
        let (facts, base) = self.facts_at(*self.sources.get(&file)?, range)?;
        let name = range.slice(self.text(file))?;
        facts
            .resolved_calls
            .iter()
            .filter_map(|(span, id)| {
                let call = absolute(*span, base);
                (call.contains_range(range)
                    && self.method_shape(*id).name == name
                    && self
                        .text(file)
                        .get(range.end().as_usize()..call.end().as_usize())?
                        .trim_start()
                        .starts_with('('))
                .then_some((call.len(), *id))
            })
            .min_by_key(|(len, _)| *len)
            .map(|(_, id)| id)
    }

    fn facts_at(
        &self,
        file: SourceFile,
        range: Utf8Range,
    ) -> Option<(&BodyInferenceResult, Utf8Offset)> {
        let db = &self.db;
        let map = file_source_map(db, file);
        let (i, anchor) = map.body_anchors.iter().enumerate().find(|(i, a)| {
            a.base <= range.start()
                && jux_db::file_body_greens(db, file)
                    .get(*i)
                    .is_some_and(|green| range.end().as_u32() - a.base.as_u32() <= green.full_len())
        })?;
        let body = BodyId::new(db, file, u32::try_from(i).ok()?);
        Some((infer_body(db, body), anchor.base))
    }

    fn expr_info(&self, id: FileId, expr: &Expr) -> Option<&(Utf8Range, String, Nullness)> {
        let range = expr.syntax().text_range();
        let (result, base) = self.facts_at(*self.sources.get(&id)?, range)?;
        result
            .expr_types
            .iter()
            .find(|(span, _, _)| absolute(*span, base) == range)
    }

    /// Displays the type at an expression from this file's full syntax tree.
    pub fn type_of_expr(&self, file: FileId, expr: &Expr) -> Option<TypeDisplay> {
        self.expr_info(file, expr)
            .map(|info| &info.1)
            .filter(|s| !s.is_empty())
            .cloned()
    }

    /// Returns the flow-sensitive nullness at an expression.
    pub fn nullability_at(&self, file: FileId, expr: &Expr) -> Option<Nullness> {
        self.expr_info(file, expr).map(|info| info.2)
    }

    /// Resolves a source or virtual call using the inferred overload, not its name alone.
    pub fn resolve_call(&self, file: FileId, call: &CallExpr) -> Option<ResolvedMethod> {
        let range = call.syntax().text_range();
        let (result, base) = self.facts_at(*self.sources.get(&file)?, range)?;
        result
            .resolved_calls
            .iter()
            .find_map(|(span, id)| (absolute(*span, base) == range).then_some(*id))
    }

    /// Resolves a path or invocation in a positioned file syntax tree.
    pub fn resolve_path(&self, id: FileId, node: &SyntaxNode) -> Option<ResolvedSymbol> {
        let db = &self.db;
        let file = *self.sources.get(&id)?;
        if let Some((facts, base)) = self.facts_at(file, node.text_range())
            && let Some((_, symbol)) = facts
                .resolved_symbols
                .iter()
                .find(|(range, _)| absolute(*range, base) == node.text_range())
        {
            return Some(*symbol);
        }
        if let Some(call) = CallExpr::cast(node.clone()) {
            return self.resolve_call(id, &call).map(Symbol::Method);
        }
        if let Some(class) = resolve_class_at(db, file, node) {
            return Some(Symbol::Class(class));
        }
        let name = match node.kind() {
            SyntaxKind::ClassType | SyntaxKind::ClassTypeSegment | SyntaxKind::QualifiedName => {
                qualified_name_text(node)?
            }
            _ => node.text_range().slice(file.text(db))?.to_owned(),
        };
        let map = file_source_map(db, file);
        for (i, span) in map.type_spans.iter().enumerate().rev() {
            if span.full_range.contains_range(node.text_range()) {
                let class = ClassId::new(db, file, u32::try_from(i).ok()?);
                if let Some(index) = class_members(db, class)
                    .fields
                    .iter()
                    .position(|f| f.name == name)
                {
                    return Some(Symbol::Field(FieldId::new(
                        db,
                        class,
                        u32::try_from(index).ok()?,
                    )));
                }
            }
        }
        self.resolve_named_class(id, &name)
    }

    fn resolve_named_class(&self, id: FileId, name: &str) -> Option<ResolvedSymbol> {
        let db = &self.db;
        let file = *self.sources.get(&id)?;
        if name.contains('.') {
            if let Some(class) = resolve_class(db, file, name) {
                return Some(Symbol::Class(class));
            }
            let view = file.view(db);
            if let Some((binary, _)) = binary_declaration(db, view, name) {
                return Some(Symbol::Bytecode(BytecodeId::new(
                    db,
                    view,
                    binary,
                    None::<String>,
                )));
            }
            return None;
        }
        if let Some(class) = resolve_class(db, file, name) {
            return Some(Symbol::Class(class));
        }
        let shape = file_decl_shape(db, file);
        let view = file.view(db);
        for path in shape
            .imports
            .iter()
            .filter(|i| !i.is_static && !i.is_module)
            .filter_map(|i| {
                if i.wildcard {
                    Some(format!("{}.{name}", i.path))
                } else {
                    (i.path.rsplit('.').next() == Some(name)).then(|| i.path.clone())
                }
            })
        {
            if let Some((binary, _)) = binary_declaration(db, view, &path) {
                return Some(Symbol::Bytecode(BytecodeId::new(
                    db,
                    view,
                    binary,
                    None::<String>,
                )));
            }
        }
        let package = shape.package.as_deref().unwrap_or("");
        if !package.is_empty()
            && let Some((binary, _)) = binary_declaration(db, view, &format!("{package}.{name}"))
        {
            return Some(Symbol::Bytecode(BytecodeId::new(
                db,
                view,
                binary,
                None::<String>,
            )));
        }
        for path in [format!("java.lang.{name}"), name.to_owned()] {
            if let Some((binary, _)) = binary_declaration(db, view, &path) {
                return Some(Symbol::Bytecode(BytecodeId::new(
                    db,
                    view,
                    binary,
                    None::<String>,
                )));
            }
        }
        None
    }

    fn name_segment_symbol(&self, id: FileId, token: &jux_syntax::SyntaxToken) -> NameSegment {
        let Some(&file) = self.sources.get(&id) else {
            return NameSegment::Unresolved;
        };
        let parent = token.parent();
        match parent.kind() {
            SyntaxKind::QualifiedName => {
                if parent
                    .parent()
                    .is_some_and(|container| container.kind() == SyntaxKind::PackageDecl)
                {
                    return NameSegment::Unresolved;
                }
                let mut prefix = String::new();
                let mut selected = false;
                for child in parent.child_tokens() {
                    if child.kind() == SyntaxKind::Ident {
                        if !prefix.is_empty() {
                            prefix.push('.');
                        }
                        prefix.push_str(child.text());
                        if child.text_range() == token.text_range() {
                            selected = true;
                            break;
                        }
                    }
                }
                if !selected || prefix.is_empty() {
                    return NameSegment::Unresolved;
                }
                let whole = parent
                    .child_tokens()
                    .filter(|child| child.kind() == SyntaxKind::Ident)
                    .last()
                    .is_some_and(|last| last.text_range() == token.text_range());
                let scoped = whole
                    .then(|| resolve_class_at(&self.db, file, &parent))
                    .flatten()
                    .map(Symbol::Class);
                match scoped.or_else(|| self.resolve_named_class(id, &prefix)) {
                    Some(symbol) => NameSegment::Symbol(symbol),
                    None => NameSegment::Unresolved,
                }
            }
            SyntaxKind::ClassTypeSegment => {
                let Some(class_type) = parent
                    .ancestors()
                    .find(|node| node.kind() == SyntaxKind::ClassType)
                else {
                    return NameSegment::Unresolved;
                };
                let mut prefix = String::new();
                let mut selected = false;
                for segment in class_type
                    .children()
                    .filter(|node| node.kind() == SyntaxKind::ClassTypeSegment)
                {
                    let Some(ident) = segment
                        .child_tokens()
                        .find(|child| child.kind() == SyntaxKind::Ident)
                    else {
                        continue;
                    };
                    if !prefix.is_empty() {
                        prefix.push('.');
                    }
                    prefix.push_str(ident.text());
                    if segment == parent {
                        selected = true;
                        break;
                    }
                }
                if !selected || prefix.is_empty() {
                    return NameSegment::Unresolved;
                }
                let scoped = (!prefix.contains('.'))
                    .then(|| resolve_class_at(&self.db, file, &parent))
                    .flatten()
                    .map(Symbol::Class);
                match scoped.or_else(|| self.resolve_named_class(id, &prefix)) {
                    Some(symbol) => NameSegment::Symbol(symbol),
                    None => NameSegment::Unresolved,
                }
            }
            _ => NameSegment::NotSegment,
        }
    }

    fn destination(&self, symbol: Symbol) -> Option<NavigationTarget> {
        let db = &self.db;
        let (class, trigger, annotation) = match symbol {
            Symbol::Class(class) => (class, TriggerDecl::Type, None),
            Symbol::Method(id) => {
                let class = id.class(db);
                let index = id.index(db);
                let origin = augmented_class(db, class)
                    .method_origins
                    .get(index as usize)?;
                (
                    class,
                    origin.map_or(TriggerDecl::Method(index), |o| o.trigger_decl),
                    origin.and_then(|o| o.annotation_idx),
                )
            }
            Symbol::Field(id) => {
                let class = id.class(db);
                let index = id.index(db);
                let origin = augmented_class(db, class)
                    .field_origins
                    .get(index as usize)?;
                (
                    class,
                    origin.map_or(TriggerDecl::Field(index), |o| o.trigger_decl),
                    origin.and_then(|o| o.annotation_idx),
                )
            }
            Symbol::EnumConstant(id) => {
                let class = id.class(db);
                let file = class.file(db);
                let map = file_source_map(db, file);
                let i = class.index(db) as usize;
                let ordinal = usize::try_from(id.index(db)).ok()?;
                let span = map.enum_constant_spans.get(i)?.get(ordinal)?;
                return Some(NavigationTarget::Source {
                    file: file.file_id(db),
                    range: span.name_range,
                });
            }
            Symbol::Bytecode(id) => {
                return Some(NavigationTarget::Binary {
                    class_name: id.class_name(db).to_owned(),
                    signature: id.signature(db).clone(),
                });
            }
            Symbol::TypeParameter(id) => return self.type_parameter_destination(id),
        };
        let file = class.file(db);
        let i = class.index(db) as usize;
        let map = file_source_map(db, file);
        let span = match trigger {
            TriggerDecl::Type => map.type_spans.get(i),
            TriggerDecl::Method(m) => map.method_spans.get(i)?.get(m as usize),
            TriggerDecl::Field(f) => map.field_spans.get(i)?.get(f as usize),
            TriggerDecl::Component(c) => map.component_spans.get(i)?.get(c as usize),
        }?;
        let range = annotation
            .and_then(|index| {
                let root = expanded_file(db, file).syntax();
                root.descendants()
                    .filter(|node| {
                        node.kind() == SyntaxKind::Annotation
                            && span.declaration_range.contains_range(node.text_range())
                    })
                    .filter(|node| {
                        !node
                            .ancestors()
                            .skip(1)
                            .any(|parent| parent.kind() == SyntaxKind::Annotation)
                    })
                    .nth(index as usize)
                    .map(|node| node.text_range())
            })
            .unwrap_or(span.name_range);
        Some(NavigationTarget::Source {
            file: file.file_id(db),
            range,
        })
    }

    fn type_parameter_destination(&self, id: TypeParamId) -> Option<NavigationTarget> {
        let db = &self.db;
        let owner = id.owner(db);
        let index = usize::try_from(id.index(db)).ok()?;
        let class = match owner {
            Symbol::Class(class) => class,
            Symbol::Method(method) => method.class(db),
            _ => return self.destination(owner),
        };
        let file = class.file(db);
        let map = file_source_map(db, file);
        let type_index = class.index(db) as usize;
        let span = match owner {
            Symbol::Class(_) => map.type_param_spans.get(type_index)?.get(index)?,
            Symbol::Method(method) => {
                let method_index = method.index(db) as usize;
                map.method_type_param_spans
                    .get(type_index)?
                    .get(method_index)?
                    .get(index)?
            }
            _ => return self.destination(owner),
        };
        Some(NavigationTarget::Source {
            file: file.file_id(db),
            range: span.name_range,
        })
    }

    fn binary_type_in_scope(
        &self,
        file: SourceFile,
        name: &str,
    ) -> Option<(String, std::sync::Arc<jux_stub::TypeDeclShape>)> {
        let db = &self.db;
        let view = file.view(db);
        if let Some(found) = binary_declaration(db, view, name) {
            return Some(found);
        }
        if let Some((outer, member)) = name.split_once('.') {
            let (base, _) = self.binary_type_in_scope(file, outer)?;
            return binary_declaration(db, view, &format!("{base}.{member}"));
        }
        let shape = file_decl_shape(db, file);
        for import in shape
            .imports
            .iter()
            .filter(|import| !import.is_module && !import.is_static)
        {
            let fqn = if import.wildcard {
                format!("{}.{}", import.path, name)
            } else if import.path.rsplit('.').next() == Some(name) {
                import.path.clone()
            } else {
                continue;
            };
            if let Some(found) = binary_declaration(db, view, &fqn) {
                return Some(found);
            }
        }
        let package = shape.package.as_deref().unwrap_or("");
        if !package.is_empty()
            && let Some(found) = binary_declaration(db, view, &format!("{package}.{name}"))
        {
            return Some(found);
        }
        binary_declaration(db, view, &format!("java.lang.{name}"))
    }

    fn qualified_enum_constant(
        &self,
        file: SourceFile,
        qualifier: &str,
        member: &str,
    ) -> Option<ResolvedSymbol> {
        let db = &self.db;
        if let Some(class) = resolve_class(db, file, qualifier) {
            let shape = class_members(db, class);
            let index = shape
                .enum_constants
                .iter()
                .position(|constant| constant == member)?;
            let ordinal = u32::try_from(index).ok()?;
            return Some(Symbol::EnumConstant(EnumConstantId::new(
                db, class, ordinal,
            )));
        }
        let (fqn, shape) = self.binary_type_in_scope(file, qualifier)?;
        if !shape
            .enum_constants
            .iter()
            .any(|constant| constant == member)
        {
            return None;
        }
        Some(Symbol::Bytecode(BytecodeId::new(
            db,
            file.view(db),
            fqn,
            Some(member.to_owned()),
        )))
    }

    fn unqualified_annotation_constant(
        &self,
        file: SourceFile,
        expr: &SyntaxNode,
        key: &str,
    ) -> Option<ResolvedSymbol> {
        let db = &self.db;
        let shape = file_decl_shape(db, file);
        for import in shape.imports.iter().filter(|import| import.is_static) {
            let owner = if import.wildcard {
                import.path.clone()
            } else if import.path.rsplit('.').next() == Some(key) {
                let (owner, _) = import.path.rsplit_once('.')?;
                owner.to_owned()
            } else {
                continue;
            };
            if let Some(symbol) = self.qualified_enum_constant(file, &owner, key) {
                return Some(symbol);
            }
        }
        let map = file_source_map(db, file);
        let mut enclosing: Vec<_> = map
            .type_spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.declaration_range.contains_range(expr.text_range()))
            .collect();
        enclosing.sort_by_key(|(_, span)| span.declaration_range.len());
        for (index, _) in enclosing {
            let ordinal = u32::try_from(index).ok()?;
            let class = ClassId::new(db, file, ordinal);
            let enum_shape = class_members(db, class);
            if let Some(position) = enum_shape
                .enum_constants
                .iter()
                .position(|constant| constant == key)
            {
                let constant = u32::try_from(position).ok()?;
                return Some(Symbol::EnumConstant(EnumConstantId::new(
                    db, class, constant,
                )));
            }
        }
        None
    }

    pub(crate) fn type_parameter_target(
        &self,
        id: FileId,
        token: &jux_syntax::SyntaxToken,
    ) -> Option<NavigationTarget> {
        self.type_parameter_symbol(id, token)
            .and_then(|symbol| self.destination(symbol))
    }

    fn type_parameter_symbol(
        &self,
        id: FileId,
        token: &jux_syntax::SyntaxToken,
    ) -> Option<ResolvedSymbol> {
        if token.parent().kind() != SyntaxKind::ClassTypeSegment {
            return None;
        }
        if token.parent().children().any(|node| {
            matches!(
                node.kind(),
                SyntaxKind::TypeArgList | SyntaxKind::Annotation
            )
        }) && token.parent().last_token().is_none_or(|last| {
            last.text_range() != token.text_range() || last.kind() != SyntaxKind::Ident
        }) {
            return None;
        }
        let db = &self.db;
        let file = *self.sources.get(&id)?;
        let shape = file_decl_shape(db, file);
        let map = file_source_map(db, file);
        let range = token.text_range();
        let name = token.text();
        let method = map
            .method_spans
            .iter()
            .enumerate()
            .flat_map(|(type_index, methods)| {
                methods
                    .iter()
                    .enumerate()
                    .map(move |(method_index, span)| (type_index, method_index, span))
            })
            .filter(|(_, _, span)| span.declaration_range.contains_range(range))
            .min_by_key(|(_, _, span)| span.declaration_range.len());
        if let Some((type_index, method_index, _)) = method {
            let type_shape = shape.types.get(type_index)?;
            let method_shape = type_shape.methods.get(method_index)?;
            if let Some(index) = method_shape
                .type_params
                .iter()
                .position(|parameter| type_param_name(parameter) == name)
            {
                let ordinal = u32::try_from(index).ok()?;
                let class = ClassId::new(db, file, u32::try_from(type_index).ok()?);
                let method = MethodId::new(db, class, u32::try_from(method_index).ok()?);
                return Some(Symbol::TypeParameter(TypeParamId::new(
                    db,
                    Symbol::Method(method),
                    ordinal,
                )));
            }
        }
        let mut enclosing: Vec<_> = map
            .type_spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.declaration_range.contains_range(range))
            .collect();
        enclosing.sort_by_key(|(_, span)| span.declaration_range.len());
        for (type_index, _) in enclosing {
            let type_shape = shape.types.get(type_index)?;
            if let Some(index) = type_shape
                .type_params
                .iter()
                .position(|parameter| type_param_name(parameter) == name)
            {
                let ordinal = u32::try_from(index).ok()?;
                let class = ClassId::new(db, file, u32::try_from(type_index).ok()?);
                return Some(Symbol::TypeParameter(TypeParamId::new(
                    db,
                    Symbol::Class(class),
                    ordinal,
                )));
            }
        }
        None
    }

    pub(crate) fn annotation_target(
        &self,
        id: FileId,
        token: &jux_syntax::SyntaxToken,
    ) -> Option<NavigationTarget> {
        self.annotation_argument_symbol(id, token)
            .and_then(|symbol| self.destination(symbol))
    }

    fn annotation_argument_symbol(
        &self,
        id: FileId,
        token: &jux_syntax::SyntaxToken,
    ) -> Option<ResolvedSymbol> {
        let db = &self.db;
        let file = *self.sources.get(&id)?;
        let mut in_arguments = false;
        for ancestor in token.parent().ancestors() {
            match ancestor.kind() {
                SyntaxKind::AnnotationArgList => {
                    in_arguments = true;
                    break;
                }
                SyntaxKind::Annotation => return None,
                _ => {}
            }
        }
        if !in_arguments {
            return None;
        }
        let expr = token.parent().ancestors().find(|node| {
            matches!(
                node.kind(),
                SyntaxKind::NameExpr | SyntaxKind::FieldAccessExpr
            ) && node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    SyntaxKind::AnnotationArgList
                        | SyntaxKind::AnnotationElemPair
                        | SyntaxKind::AnnotationArrayInit
                )
            })
        })?;
        let text = expr.text_range().slice(file.text(db))?.trim();
        let is_member = expr
            .last_token()
            .is_some_and(|last| last.text_range() == token.text_range());
        if expr.kind() == SyntaxKind::FieldAccessExpr && is_member {
            let (qualifier, member) = text.rsplit_once('.')?;
            let member = member.trim();
            if member != token.text() {
                return None;
            }
            return self.qualified_enum_constant(file, qualifier.trim(), member);
        }
        if is_member {
            return self.unqualified_annotation_constant(file, &expr, text);
        }
        let mut prefix = String::new();
        let mut selected = false;
        for candidate in expr
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
        {
            if candidate.kind() == SyntaxKind::Ident {
                if !prefix.is_empty() {
                    prefix.push('.');
                }
                prefix.push_str(candidate.text());
                if candidate.text_range() == token.text_range() {
                    selected = true;
                    break;
                }
            }
        }
        if !selected || prefix.is_empty() {
            return None;
        }
        if let Some(class) = resolve_class(db, file, &prefix) {
            return Some(Symbol::Class(class));
        }
        let (binary, _) = self.binary_type_in_scope(file, &prefix)?;
        Some(Symbol::Bytecode(BytecodeId::new(
            db,
            file.view(db),
            binary,
            None::<String>,
        )))
    }

    pub(crate) fn inferred_target(
        &self,
        id: FileId,
        token: &jux_syntax::SyntaxToken,
    ) -> Option<NavigationTarget> {
        let file = *self.sources.get(&id)?;
        let (facts, base) = self.facts_at(file, token.text_range())?;
        for node in token.parent().ancestors() {
            let range = node.text_range();
            let name = if node.kind() == SyntaxKind::CallExpr {
                node.children()
                    .next()
                    .and_then(|callee| callee.last_token())
            } else {
                node.last_token()
            };
            if name.is_none_or(|name| name.text_range() != token.text_range()) {
                continue;
            }
            if let Some((_, symbol)) = facts
                .resolved_symbols
                .iter()
                .find(|(span, _)| absolute(*span, base) == range)
            {
                return self.destination(*symbol);
            }
            if let Some((_, method)) = facts
                .resolved_calls
                .iter()
                .find(|(span, _)| absolute(*span, base) == range)
            {
                return self.destination(Symbol::Method(*method));
            }
        }
        None
    }

    /// Looks up the identifier at the cursor and projects its target in this snapshot.
    pub fn goto_definition(&self, id: FileId, offset: Utf8Offset) -> Vec<NavigationTarget> {
        let Some(&file) = self.sources.get(&id) else {
            return Vec::new();
        };
        let root = expanded_file(&self.db, file).syntax();
        let Some(token) = root
            .descendants_with_tokens()
            .filter_map(jux_syntax::SyntaxElement::into_token)
            .find(|t| t.text_range().contains(offset) && t.kind() == SyntaxKind::Ident)
        else {
            return Vec::new();
        };
        if let Some(target) = self
            .type_parameter_target(id, &token)
            .or_else(|| self.annotation_target(id, &token))
        {
            return vec![target];
        }
        let parent = token.parent();
        let symbol = match self.name_segment_symbol(id, &token) {
            NameSegment::Symbol(symbol) => Some(symbol),
            NameSegment::Unresolved => None,
            NameSegment::NotSegment => {
                let call = parent
                    .ancestors()
                    .take_while(|n| n.kind() != SyntaxKind::ArgList)
                    .find_map(CallExpr::cast)
                    .filter(|call| {
                        call.syntax()
                            .children()
                            .next()
                            .and_then(|c| c.last_token())
                            .is_some_and(|t| t.text_range() == token.text_range())
                    });
                call.and_then(|call| self.resolve_path(id, call.syntax()))
                    .or_else(|| {
                        parent
                            .ancestors()
                            .find(|n| {
                                n.kind() == SyntaxKind::ClassType
                                    && n.text_range().end() == token.text_range().end()
                            })
                            .and_then(|ty| self.resolve_path(id, &ty))
                    })
                    .or_else(|| self.resolve_path(id, &parent))
            }
        };
        symbol
            .and_then(|s| self.destination(s))
            .into_iter()
            .collect()
    }
}

enum NameSegment {
    NotSegment,
    Unresolved,
    Symbol(ResolvedSymbol),
}

fn type_param_name(raw: &str) -> &str {
    raw.split_whitespace().next().unwrap_or(raw)
}

fn qualified_name_text(node: &SyntaxNode) -> Option<String> {
    let mut name = String::new();
    for token in node
        .descendants_with_tokens()
        .filter_map(jux_syntax::SyntaxElement::into_token)
    {
        match token.kind() {
            SyntaxKind::Ident => name.push_str(token.identifier_text()?.as_ref()),
            SyntaxKind::Dot => name.push('.'),
            SyntaxKind::Lt => break,
            _ => {}
        }
    }
    (!name.is_empty()).then_some(name)
}

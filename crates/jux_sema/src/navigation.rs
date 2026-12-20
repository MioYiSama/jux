//! Presentation queries resolve ordinals against the same revision as inference.

use crate::{AnalysisSession, absolute};
use jux_augment::{TriggerDecl, augmented_class, class_members};
use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_db::{SourceFile, file_decl_shape, file_source_map};
use jux_hir::{
    BodyId, BytecodeId, ClassId, FieldId, MethodId, Symbol, bytecode_class_data, expanded_file,
    resolve_class_at,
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
        let name = node.text_range().slice(file.text(db))?;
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
            .chain([format!("java.lang.{name}"), name.to_owned()])
        {
            if bytecode_class_data(db, view, &path).is_some() {
                return Some(Symbol::Bytecode(BytecodeId::new(
                    db,
                    view,
                    path,
                    None::<String>,
                )));
            }
        }
        None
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
            Symbol::Bytecode(id) => {
                return Some(NavigationTarget::Binary {
                    class_name: id.class_name(db).to_owned(),
                    signature: id.signature(db).clone(),
                });
            }
            Symbol::TypeParameter(id) => return self.destination(id.owner(db)),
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
        let parent = token.parent();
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
        let symbol = call
            .and_then(|call| self.resolve_path(id, call.syntax()))
            .or_else(|| {
                parent
                    .ancestors()
                    .find(|n| {
                        n.kind() == SyntaxKind::ClassType
                            && n.text_range().end() == token.text_range().end()
                    })
                    .and_then(|ty| self.resolve_path(id, &ty))
            })
            .or_else(|| self.resolve_path(id, &parent));
        symbol
            .and_then(|s| self.destination(s))
            .into_iter()
            .collect()
    }
}

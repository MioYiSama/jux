//! Document and workspace declaration outlines.

use crate::{Context, Target};
use jux_base::Utf8Range;
use jux_stub::{DeclSpan, TypeKind};

/// A source declaration in an outline.
#[derive(Debug, Clone)]
pub struct DocumentSymbol {
    /// Display name.
    pub name: String,
    /// LSP-compatible symbol kind.
    pub kind: u32,
    /// Complete declaration range.
    pub range: Utf8Range,
    /// Name range within the declaration.
    pub selection: Utf8Range,
    /// Nested declarations.
    pub children: Vec<Self>,
}

/// A workspace declaration and its location.
#[derive(Debug, Clone)]
pub struct WorkspaceSymbol {
    /// Display name.
    pub name: String,
    /// LSP-compatible symbol kind.
    pub kind: u32,
    /// Enclosing type or package.
    pub container: Option<String>,
    /// Source location.
    pub target: Target,
}

fn kind(kind: TypeKind) -> u32 {
    match kind {
        TypeKind::Interface | TypeKind::Annotation => 11,
        TypeKind::Enum => 10,
        TypeKind::Record => 23,
        _ => 5,
    }
}

fn item(name: &str, kind: u32, span: &DeclSpan) -> DocumentSymbol {
    DocumentSymbol {
        name: name.to_owned(),
        kind,
        range: span.declaration_range,
        selection: span.name_range,
        children: Vec::new(),
    }
}

/// Returns the source outline, including nested types and members.
pub fn document_symbols(ctx: &Context<'_>) -> Vec<DocumentSymbol> {
    fn build(
        index: usize,
        shape: &jux_stub::FileDeclShape,
        map: &jux_stub::DeclSourceMap,
    ) -> Option<DocumentSymbol> {
        let ty = shape.types.get(index)?;
        let mut symbol = item(&ty.name, kind(ty.kind), map.type_spans.get(index)?);
        if let Some(spans) = map.field_spans.get(index) {
            symbol.children.extend(
                ty.fields
                    .iter()
                    .zip(spans)
                    .map(|(field, span)| item(&field.name, 8, span)),
            );
        }
        if let Some(spans) = map.component_spans.get(index) {
            symbol.children.extend(
                ty.components
                    .iter()
                    .zip(spans)
                    .map(|(field, span)| item(&field.name, 8, span)),
            );
        }
        if let Some(spans) = map.method_spans.get(index) {
            symbol
                .children
                .extend(ty.methods.iter().zip(spans).map(|(method, span)| {
                    item(&method.name, if method.constructor { 9 } else { 6 }, span)
                }));
        }
        symbol.children.extend(
            shape
                .types
                .iter()
                .enumerate()
                .filter(|(_, nested)| nested.parent == u32::try_from(index).ok())
                .filter_map(|(child, _)| build(child, shape, map)),
        );
        symbol.children.sort_by_key(|child| child.range.start());
        Some(symbol)
    }
    fn insert_constant(symbols: &mut [DocumentSymbol], constant: DocumentSymbol) {
        for symbol in symbols {
            if symbol.range.contains_range(constant.range) {
                if symbol.children.iter().any(|child| {
                    child.range.contains_range(constant.range)
                        && matches!(child.kind, 5 | 10 | 11 | 23)
                }) {
                    insert_constant(&mut symbol.children, constant);
                } else {
                    symbol.children.push(constant);
                    symbol.children.sort_by_key(|child| child.range.start());
                }
                return;
            }
        }
    }
    let shape = ctx.session.decl_shape(ctx.file);
    let map = ctx.session.source_map(ctx.file);
    let mut roots: Vec<_> = shape
        .top_level_types
        .iter()
        .filter_map(|index| build(*index as usize, shape, map))
        .collect();
    for node in jux_syntax::parse(ctx.session.text(ctx.file), jux_syntax::ParseMode::Chameleon)
        .syntax()
        .descendants()
        .filter(|node| node.kind() == jux_syntax::SyntaxKind::EnumConstant)
    {
        if let Some(name) = node
            .child_tokens()
            .find(|token| token.kind() == jux_syntax::SyntaxKind::Ident)
        {
            insert_constant(
                &mut roots,
                DocumentSymbol {
                    name: name.text().to_owned(),
                    kind: 22,
                    range: node.text_range(),
                    selection: name.text_range(),
                    children: Vec::new(),
                },
            );
        }
    }
    roots
}

fn matches_query(name: &str, query: &str) -> bool {
    if query.is_empty() || name.to_lowercase().contains(&query.to_lowercase()) {
        return true;
    }
    let mut query = query.chars().flat_map(char::to_lowercase);
    let mut next = query.next();
    for ch in name.chars().filter(|ch| ch.is_uppercase()) {
        if next == ch.to_lowercase().next() {
            next = query.next();
        }
    }
    next.is_none()
}

/// Finds matching workspace source declarations in deterministic order.
pub fn workspace_symbols(ctx: &Context<'_>, query: &str) -> Vec<WorkspaceSymbol> {
    let mut result = Vec::new();
    for file in ctx.session.files() {
        let shape = ctx.session.decl_shape(file);
        let map = ctx.session.source_map(file);
        for (index, ty) in shape.types.iter().enumerate() {
            let container = ty
                .parent
                .and_then(|parent| shape.types.get(parent as usize).map(|t| t.name.clone()))
                .or_else(|| shape.package.clone());
            let path = ctx.session.path(file);
            if matches_query(&ty.name, query)
                && let Some(span) = map.type_spans.get(index)
            {
                result.push(WorkspaceSymbol {
                    name: ty.name.clone(),
                    kind: kind(ty.kind),
                    container: container.clone(),
                    target: Target {
                        path: path.to_path_buf(),
                        range: span.name_range,
                    },
                });
            }
            if let Some(spans) = map.field_spans.get(index) {
                for (field, span) in ty
                    .fields
                    .iter()
                    .zip(spans)
                    .filter(|(field, _)| matches_query(&field.name, query))
                {
                    result.push(WorkspaceSymbol {
                        name: field.name.clone(),
                        kind: 8,
                        container: Some(ty.name.clone()),
                        target: Target {
                            path: path.to_path_buf(),
                            range: span.name_range,
                        },
                    });
                }
            }
            if let Some(spans) = map.method_spans.get(index) {
                for (method, span) in ty
                    .methods
                    .iter()
                    .zip(spans)
                    .filter(|(method, _)| matches_query(&method.name, query))
                {
                    result.push(WorkspaceSymbol {
                        name: method.name.clone(),
                        kind: if method.constructor { 9 } else { 6 },
                        container: Some(ty.name.clone()),
                        target: Target {
                            path: path.to_path_buf(),
                            range: span.name_range,
                        },
                    });
                }
            }
        }
    }
    result.sort_by(|a, b| {
        (&a.name, &a.target.path, a.target.range.start()).cmp(&(
            &b.name,
            &b.target.path,
            b.target.range.start(),
        ))
    });
    result
}

#[cfg(test)]
mod tests {
    use super::matches_query;
    #[test]
    fn substring_and_camel_hump_search() {
        assert!(matches_query("HashMap", "hm"));
        assert!(matches_query("HashMap", "ash"));
        assert!(!matches_query("HashMap", "hx"));
    }
}

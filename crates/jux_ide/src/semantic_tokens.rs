//! Protocol-independent semantic classifications of Java identifiers.

use crate::Context;
use jux_base::Utf8Range;
use jux_stub::TypeKind;
use jux_syntax::{SyntaxElement, SyntaxKind};
use std::collections::HashMap;

/// Token types, in the order used by the protocol legend.
pub const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "class",
    "interface",
    "enum",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "method",
    "decorator",
];
/// Token modifiers, in the order used by the protocol legend.
pub const TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "readonly",
    "static",
    "deprecated",
    "abstract",
    "modification",
    "defaultLibrary",
    "synthetic",
];

/// One single-line identifier classification in UTF-8 coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticToken {
    /// Exact identifier range.
    pub range: Utf8Range,
    /// Index into [`TOKEN_TYPES`].
    pub token_type: u32,
    /// Bit set indexed by [`TOKEN_MODIFIERS`].
    pub modifiers: u32,
}

fn modifiers(text: &str, annotations: &[String]) -> u32 {
    let mut bits = 1;
    for (word, bit) in [("final", 1), ("static", 2), ("abstract", 4)] {
        if text.split_whitespace().any(|part| part == word) {
            bits |= 1 << bit;
        }
    }
    if annotations
        .iter()
        .any(|a| a.trim_start_matches('@').starts_with("Deprecated"))
    {
        bits |= 1 << 3;
    }
    bits
}

/// Classifies identifiers intersecting `range`, or the whole document when absent.
#[expect(
    clippy::too_many_lines,
    reason = "classification combines source declarations, resolution, and syntax in one traversal"
)]
pub fn semantic_tokens(ctx: &Context<'_>, range: Option<Utf8Range>) -> Vec<SemanticToken> {
    let shape = ctx.session.decl_shape(ctx.file);
    let map = ctx.session.source_map(ctx.file);
    let mut declarations = HashMap::new();
    for (i, ty) in shape.types.iter().enumerate() {
        let ty_kind = match ty.kind {
            TypeKind::Interface | TypeKind::Annotation => 2,
            TypeKind::Enum => 3,
            TypeKind::Record => 4,
            _ => 1,
        };
        if let Some(span) = map.type_spans.get(i) {
            declarations.insert(
                span.name_range,
                (ty_kind, modifiers(&ty.modifiers, &ty.annotations)),
            );
        }
        if let Some(spans) = map.field_spans.get(i) {
            for (field, span) in ty.fields.iter().zip(spans) {
                declarations.insert(
                    span.name_range,
                    (8, modifiers(&field.modifiers, &field.annotations)),
                );
            }
        }
        if let Some(spans) = map.component_spans.get(i) {
            for (field, span) in ty.components.iter().zip(spans) {
                declarations.insert(
                    span.name_range,
                    (8, modifiers(&field.modifiers, &field.annotations)),
                );
            }
        }
        if let Some(spans) = map.method_spans.get(i) {
            for (method, span) in ty.methods.iter().zip(spans) {
                declarations.insert(
                    span.name_range,
                    (10, modifiers(&method.modifiers, &method.annotations)),
                );
            }
        }
    }
    let parse = ctx.session.parse(ctx.file);
    let mut result = Vec::new();
    for token in parse
        .syntax()
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| t.kind() == SyntaxKind::Ident)
    {
        let span = token.text_range();
        if range.is_some_and(|r| span.end() <= r.start() || span.start() >= r.end()) {
            continue;
        }
        let parent = token.parent();
        let resolved = if matches!(
            parent.kind(),
            SyntaxKind::NameExpr
                | SyntaxKind::FieldAccessExpr
                | SyntaxKind::CallExpr
                | SyntaxKind::ClassTypeSegment
        ) {
            ctx.session
                .symbol_at(ctx.file, span.start())
                .and_then(|resolution| match resolution.target {
                    jux_sema::NavigationTarget::Source { file, range } => {
                        let target_shape = ctx.session.decl_shape(file);
                        let target_map = ctx.session.source_map(file);
                        let resolved = target_shape.types.iter().enumerate().find_map(|(i, ty)| {
                            if target_map
                                .type_spans
                                .get(i)
                                .is_some_and(|s| s.name_range == range)
                            {
                                let kind = match ty.kind {
                                    TypeKind::Interface | TypeKind::Annotation => 2,
                                    TypeKind::Enum => 3,
                                    TypeKind::Record => 4,
                                    _ => 1,
                                };
                                return Some((
                                    kind,
                                    modifiers(&ty.modifiers, &ty.annotations) & !1,
                                ));
                            }
                            if let Some(index) = target_map
                                .field_spans
                                .get(i)
                                .and_then(|spans| spans.iter().position(|s| s.name_range == range))
                            {
                                let field = ty.fields.get(index)?;
                                return Some((
                                    8,
                                    modifiers(&field.modifiers, &field.annotations) & !1,
                                ));
                            }
                            if let Some(index) = target_map
                                .method_spans
                                .get(i)
                                .and_then(|spans| spans.iter().position(|s| s.name_range == range))
                            {
                                let method = ty.methods.get(index)?;
                                return Some((
                                    10,
                                    modifiers(&method.modifiers, &method.annotations) & !1,
                                ));
                            }
                            None
                        });
                        if range
                            .slice(ctx.session.text(file))
                            .is_some_and(|name| name != token.text())
                            && matches!(
                                parent.kind(),
                                SyntaxKind::CallExpr | SyntaxKind::FieldAccessExpr
                            )
                        {
                            Some((
                                if parent.kind() == SyntaxKind::CallExpr
                                    || parent
                                        .parent()
                                        .is_some_and(|outer| outer.kind() == SyntaxKind::CallExpr)
                                {
                                    10
                                } else {
                                    8
                                },
                                resolved.map_or(1 << 7, |(_, flags)| flags | (1 << 7)),
                            ))
                        } else {
                            resolved
                        }
                    }
                    jux_sema::NavigationTarget::Binary { signature, .. } => Some((
                        if signature.as_deref().is_some_and(|s| s.contains('(')) {
                            10
                        } else if signature.is_some() {
                            8
                        } else {
                            1
                        },
                        1 << 6,
                    )),
                })
        } else {
            None
        };
        let classification = declarations.get(&span).copied().or(resolved).or_else(|| {
            let mut ancestors = parent.ancestors();
            ancestors.find_map(|node| match node.kind() {
                SyntaxKind::PackageDecl | SyntaxKind::ImportDecl => Some((0, 0)),
                SyntaxKind::Annotation => Some((11, 0)),
                SyntaxKind::TypeParam => Some((5, 1)),
                SyntaxKind::Param | SyntaxKind::CatchParam => Some((6, 1)),
                SyntaxKind::EnumConstant => Some((9, 1)),
                SyntaxKind::ClassType | SyntaxKind::ClassTypeSegment => Some((1, 0)),
                SyntaxKind::CallExpr => Some((10, 0)),
                SyntaxKind::FieldAccessExpr => Some((8, 0)),
                SyntaxKind::VarDeclarator => Some((7, 1)),
                SyntaxKind::NameExpr => Some((7, 0)),
                _ => None,
            })
        });
        if let Some((token_type, mut modifiers)) = classification {
            if modifiers & 1 != 0
                && matches!(token_type, 6 | 7)
                && parent
                    .ancestors()
                    .take_while(|node| {
                        !matches!(node.kind(), SyntaxKind::Block | SyntaxKind::MethodDecl)
                    })
                    .any(|node| {
                        node.child_tokens()
                            .any(|token| token.kind() == SyntaxKind::FinalKw)
                            || node
                                .children()
                                .filter(|child| child.kind() == SyntaxKind::Modifiers)
                                .any(|child| {
                                    child
                                        .child_tokens()
                                        .any(|token| token.kind() == SyntaxKind::FinalKw)
                                })
                    })
            {
                modifiers |= 1 << 1;
            }
            if parent
                .ancestors()
                .take_while(|node| !matches!(node.kind(), SyntaxKind::Block | SyntaxKind::ExprStmt))
                .any(|node| match node.kind() {
                    SyntaxKind::AssignExpr => node
                        .children()
                        .next()
                        .and_then(|lhs| lhs.last_token())
                        .is_some_and(|last| last.text_range() == span),
                    SyntaxKind::PrefixExpr | SyntaxKind::PostfixExpr => {
                        node.child_tokens().any(|token| {
                            matches!(token.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus)
                        }) && node
                            .children()
                            .next()
                            .and_then(|operand| operand.last_token())
                            .is_some_and(|last| last.text_range() == span)
                    }
                    _ => false,
                })
            {
                modifiers |= 1 << 5;
            }
            result.push(SemanticToken {
                range: span,
                token_type,
                modifiers,
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::semantic_tokens;
    use crate::Context;
    use jux_base::{Utf8Offset, Utf8Range};
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    #[test]
    fn assignment_target_is_marked_as_modification() {
        let source = "class A { void f() { int x = 0; x = 2; } }";
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "A.java".into(), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new(""),
        };
        let position = Utf8Offset::try_from_usize(source.find("x = 2").expect("assignment"))
            .expect("small source");
        let tokens = semantic_tokens(&ctx, None);
        assert!(
            tokens
                .iter()
                .any(|token| token.range.start() == position && token.modifiers & (1 << 5) != 0),
            "{tokens:?}"
        );
    }

    #[test]
    fn declarations_and_range_are_consistent() {
        let source = "class A { static final int field = 1; void run() {} }";
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView::default());
        let file = host.add_file(module, "A.java".into(), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new(""),
        };
        let all = semantic_tokens(&ctx, None);
        let field = all
            .iter()
            .find(|token| token.range.slice(source) == Some("field"))
            .expect("field token");
        assert_eq!(field.token_type, 8);
        assert_eq!(field.modifiers & 7, 7);
        let range = Utf8Range::new(Utf8Offset::new(0), field.range.start());
        assert!(
            semantic_tokens(&ctx, Some(range))
                .iter()
                .all(|token| token.range.end() <= range.end())
        );
    }
}

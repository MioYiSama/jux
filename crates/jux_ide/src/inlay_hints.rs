//! Inferred local types and resolved call parameter names.

use crate::Context;
use jux_base::{Utf8Offset, Utf8Range};
use jux_sema::NavigationTarget;
use jux_syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

/// An inlay displayed at a UTF-8 offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlayHint {
    /// Insertion position.
    pub position: Utf8Offset,
    /// Display text.
    pub label: String,
    /// LSP hint kind: type (1) or parameter (2).
    pub kind: u32,
}

fn absolute(base: Utf8Offset, relative: Utf8Offset) -> Option<Utf8Offset> {
    base.checked_add(relative)
}
fn includes(range: Utf8Range, position: Utf8Offset) -> bool {
    range.start() <= position && position <= range.end()
}
fn tokens(node: &SyntaxNode) -> impl Iterator<Item = jux_syntax::SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
}

fn binary_parameters(
    shape: jux_stub::TypeDeclShape,
    signature: Option<&str>,
) -> Option<Vec<jux_stub::ParamShape>> {
    shape
        .methods
        .into_iter()
        .find(|method| {
            let candidate = format!(
                "{}({})",
                method.name,
                method
                    .params
                    .iter()
                    .map(|param| param.ty.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            signature == Some(candidate.as_str())
        })
        .map(|method| method.params)
}

/// Returns type and parameter hints within the requested source range.
#[expect(
    clippy::too_many_lines,
    reason = "all hint kinds share one body traversal and inference context"
)]
pub fn inlay_hints(ctx: &Context<'_>, range: Utf8Range) -> Vec<InlayHint> {
    let mut hints = Vec::new();
    let map = ctx.session.source_map(ctx.file);
    for anchor in &map.body_anchors {
        let Some(facts) = ctx.session.body_facts(ctx.file, anchor.base) else {
            continue;
        };
        for node in facts.hir.root.descendants() {
            if node.kind() == SyntaxKind::LocalVarDeclStmt
                && node
                    .descendants()
                    .any(|child| child.kind() == SyntaxKind::VarType)
            {
                for declarator in node
                    .children()
                    .filter(|child| child.kind() == SyntaxKind::VarDeclarator)
                {
                    let Some(name) =
                        tokens(&declarator).find(|token| token.kind() == SyntaxKind::Ident)
                    else {
                        continue;
                    };
                    let Some(position) = absolute(facts.base, name.text_range().end()) else {
                        continue;
                    };
                    if !includes(range, position) {
                        continue;
                    }
                    let decl_range = declarator.text_range();
                    let ty = facts
                        .inference
                        .expr_types
                        .iter()
                        .filter(|(r, _, _)| {
                            r.start() >= name.text_range().end() && r.end() <= decl_range.end()
                        })
                        .max_by_key(|(r, _, _)| r.len())
                        .map(|(_, ty, _)| ty);
                    if let Some(ty) = ty.filter(|ty| !ty.is_empty() && *ty != "<unknown>") {
                        hints.push(InlayHint {
                            position,
                            label: format!(": {ty}"),
                            kind: 1,
                        });
                    }
                }
            }
            if node.kind() == SyntaxKind::LambdaExpr {
                let body_range = node.text_range();
                for parameter in node
                    .descendants()
                    .filter(|child| child.kind() == SyntaxKind::LambdaParam)
                {
                    let mut names = parameter
                        .child_tokens()
                        .filter(|token| token.kind() == SyntaxKind::Ident);
                    let Some(name) = names.next() else {
                        continue;
                    };
                    if names.next().is_some()
                        || parameter.children().any(|child| {
                            matches!(
                                child.kind(),
                                SyntaxKind::ClassType
                                    | SyntaxKind::PrimitiveType
                                    | SyntaxKind::VarType
                            )
                        })
                    {
                        continue;
                    }
                    let Some(position) = absolute(facts.base, name.text_range().end()) else {
                        continue;
                    };
                    if !includes(range, position) {
                        continue;
                    }
                    let ty = node
                        .descendants()
                        .filter(|child| {
                            child.kind() == SyntaxKind::NameExpr
                                && child.to_full_string().trim() == name.text()
                        })
                        .find_map(|reference| {
                            facts
                                .inference
                                .expr_types
                                .iter()
                                .find(|(r, _, _)| {
                                    *r == reference.text_range() && body_range.contains_range(*r)
                                })
                                .map(|(_, ty, _)| ty)
                        });
                    if let Some(ty) = ty.filter(|ty| !ty.is_empty() && *ty != "<unknown>") {
                        hints.push(InlayHint {
                            position,
                            label: format!(": {ty}"),
                            kind: 1,
                        });
                    }
                }
            }
            if node.kind() != SyntaxKind::CallExpr {
                continue;
            }
            if let Some(outer) = node.parent().and_then(|parent| match parent.kind() {
                SyntaxKind::CallExpr => Some(parent),
                SyntaxKind::FieldAccessExpr => parent
                    .parent()
                    .filter(|outer| outer.kind() == SyntaxKind::CallExpr),
                _ => None,
            }) && let (Some(position), Some(outer_end)) = (
                absolute(facts.base, node.text_range().end()),
                absolute(facts.base, outer.text_range().end()),
            ) && includes(range, position)
                && ctx
                    .session
                    .text(ctx.file)
                    .get(position.as_usize()..outer_end.as_usize())
                    .is_some_and(|suffix| suffix.contains('\n') || suffix.contains('\r'))
                && let Some((_, ty, _)) = facts.inference.expr_types.iter().find(|(span, ty, _)| {
                    *span == node.text_range()
                        && !ty.is_empty()
                        && ty != "<unknown>"
                        && ty != "void"
                })
            {
                hints.push(InlayHint {
                    position,
                    label: format!(": {ty}"),
                    kind: 1,
                });
            }
            let Some(args) = node
                .children()
                .find(|child| child.kind() == SyntaxKind::ArgList)
            else {
                continue;
            };
            let Some(name) = tokens(&node)
                .filter(|token| {
                    token.kind() == SyntaxKind::Ident
                        && token.text_range().end() <= args.text_range().start()
                })
                .last()
            else {
                continue;
            };
            let Some(offset) = absolute(facts.base, name.text_range().start()) else {
                continue;
            };
            let Some(resolution) = ctx.session.symbol_at(ctx.file, offset) else {
                continue;
            };
            let params = match resolution.target {
                NavigationTarget::Source {
                    file,
                    range: target,
                } => {
                    let shape = ctx.session.decl_shape(file);
                    let source_map = ctx.session.source_map(file);
                    shape
                        .types
                        .iter()
                        .enumerate()
                        .find_map(|(i, ty)| {
                            source_map
                                .method_spans
                                .get(i)
                                .and_then(|spans| {
                                    spans.iter().position(|span| span.name_range == target)
                                })
                                .and_then(|idx| ty.methods.get(idx))
                        })
                        .map(|method| method.params.clone())
                }
                NavigationTarget::Binary {
                    class_name,
                    signature,
                } => ctx
                    .session
                    .resolve_binary_class(ctx.file, &class_name)
                    .and_then(|class| binary_parameters(class.shape, signature.as_deref())),
            };
            let Some(params) = params else {
                continue;
            };
            for (arg, param) in args.children().zip(&params) {
                let Some(position) = absolute(facts.base, arg.text_range().start()) else {
                    continue;
                };
                if !includes(range, position)
                    || arg.to_full_string().trim() == param.name
                    || param.name.is_empty()
                {
                    continue;
                }
                hints.push(InlayHint {
                    position,
                    label: format!("{}:", param.name),
                    kind: 2,
                });
            }
        }
    }
    hints.sort_by_key(|hint| hint.position);
    hints.dedup();
    hints
}

#[cfg(test)]
mod tests {
    use super::inlay_hints;
    use crate::Context;
    use jux_base::{Utf8Offset, Utf8Range};
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    fn hints_for(source: &str) -> Vec<super::InlayHint> {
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
        let range = Utf8Range::new(
            Utf8Offset::ZERO,
            Utf8Offset::try_from_usize(source.len()).expect("small source"),
        );
        inlay_hints(&ctx, range)
    }

    #[test]
    fn source_parameter_hint_omits_matching_name() {
        let source =
            "class A { void use(int count) {} void f(int count) { use(count); use(42); } }";
        let hints = hints_for(source);
        let expected =
            Utf8Offset::try_from_usize(source.find("42").expect("argument")).expect("small source");
        assert!(
            hints
                .iter()
                .any(|hint| hint.position == expected && hint.label == "count:"),
            "{hints:?}"
        );
        let same = Utf8Offset::try_from_usize(source.find("use(count)").expect("call") + 4)
            .expect("small source");
        assert!(
            !hints
                .iter()
                .any(|hint| hint.position == same && hint.kind == 2)
        );
    }

    #[test]
    fn binary_overload_uses_selected_signature_parameter_names() {
        use jux_stub::{MethodDeclShape, ParamShape, TypeDeclShape};
        let method = |ty: &str, name: &str| MethodDeclShape {
            name: "set".into(),
            params: vec![ParamShape {
                ty: ty.into(),
                name: name.into(),
                ..ParamShape::default()
            }],
            ..MethodDeclShape::default()
        };
        let class = TypeDeclShape {
            methods: vec![method("int", "count"), method("String", "label")],
            ..TypeDeclShape::default()
        };
        let params =
            super::binary_parameters(class, Some("set(String)")).expect("selected overload");
        assert_eq!(params[0].name, "label");
    }

    #[test]
    fn lambda_parameter_type_comes_from_the_target_interface() {
        let source =
            "interface F { int apply(int x); } class A { void f() { F fn = x -> x + 1; } }";
        let hints = hints_for(source);
        let expected = Utf8Offset::try_from_usize(source.find("x ->").expect("lambda") + 1)
            .expect("small source");
        assert!(
            hints
                .iter()
                .any(|hint| hint.position == expected && hint.label == ": int"),
            "{hints:?}"
        );
    }

    #[test]
    fn multiline_chain_shows_intermediate_type() {
        let source = "class A { A next() { return this; } void f() { next()\n.next(); } }";
        let hints = hints_for(source);
        let expected = Utf8Offset::try_from_usize(source.find("next()\n").expect("chain") + 6)
            .expect("small source");
        assert!(
            hints
                .iter()
                .any(|hint| hint.position == expected && hint.label == ": A"),
            "{hints:?}"
        );
    }

    #[test]
    fn inferred_var_hint_is_inside_requested_range() {
        let source = "class A { void f() { var count = 123; } }";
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
        let full = Utf8Range::new(
            Utf8Offset::ZERO,
            Utf8Offset::try_from_usize(source.len()).expect("small source"),
        );
        let hints = inlay_hints(&ctx, full);
        let expected =
            Utf8Offset::try_from_usize(source.find("count").expect("local") + "count".len())
                .expect("small source");
        assert!(
            hints
                .iter()
                .any(|hint| hint.position == expected && hint.label == ": int"),
            "{hints:?}"
        );
        assert_eq!(
            inlay_hints(&ctx, Utf8Range::new(Utf8Offset::ZERO, Utf8Offset::new(5))),
            Vec::new()
        );
    }
}

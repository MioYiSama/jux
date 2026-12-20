//! Markdown hover cards for resolved declarations.

use crate::{Context, javadoc};
use jux_base::{Utf8Offset, Utf8Range};
use jux_sema::NavigationTarget;
use jux_stub::{DeclSpan, TypeKind};
use std::fmt::Write as _;

/// Markdown content and the source occurrence it describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    /// Source occurrence highlighted by the editor.
    pub range: Utf8Range,
    /// Markdown document.
    pub markdown: String,
}

fn declaration(
    shape: &jux_stub::FileDeclShape,
    map: &jux_stub::DeclSourceMap,
    range: Utf8Range,
) -> Option<(String, Option<Utf8Range>)> {
    for (i, ty) in shape.types.iter().enumerate() {
        let span = map.type_spans.get(i)?;
        if span.name_range == range {
            let kind = match ty.kind {
                TypeKind::Record => "record",
                TypeKind::Enum => "enum",
                TypeKind::Interface => "interface",
                TypeKind::Annotation => "@interface",
                _ => "class",
            };
            let params = if ty.type_params.is_empty() {
                String::new()
            } else {
                format!("<{}>", ty.type_params.join(", "))
            };
            return Some((
                format!("{} {kind} {}{params}", ty.modifiers, ty.name)
                    .trim()
                    .to_owned(),
                span.javadoc_range,
            ));
        }
        for (j, field) in ty.fields.iter().enumerate() {
            let span = map.field_spans.get(i)?.get(j)?;
            if span.name_range == range {
                let value = field
                    .constant
                    .as_ref()
                    .map_or_else(String::new, |v| format!(" = {v}"));
                return Some((
                    format!("{} {} {}{value}", field.modifiers, field.ty, field.name)
                        .trim()
                        .to_owned(),
                    span.javadoc_range,
                ));
            }
        }
        for (j, method) in ty.methods.iter().enumerate() {
            let span = map.method_spans.get(i)?.get(j)?;
            if span.name_range == range {
                let params = method
                    .params
                    .iter()
                    .map(|p| format!("{} {}", p.ty, p.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let generic = if method.type_params.is_empty() {
                    String::new()
                } else {
                    format!("<{}> ", method.type_params.join(", "))
                };
                let throws = if method.throws.is_empty() {
                    String::new()
                } else {
                    format!(" throws {}", method.throws.join(", "))
                };
                return Some((
                    format!(
                        "{} {generic}{} {}({params}){throws}",
                        method.modifiers, method.return_type, method.name
                    )
                    .trim()
                    .to_owned(),
                    span.javadoc_range,
                ));
            }
        }
        for (j, field) in ty.components.iter().enumerate() {
            let span: &DeclSpan = map.component_spans.get(i)?.get(j)?;
            if span.name_range == range {
                return Some((format!("{} {}", field.ty, field.name), span.javadoc_range));
            }
        }
    }
    None
}

/// Produces a Markdown signature and documentation for the resolved symbol.
#[must_use]
pub fn hover(ctx: &Context<'_>, offset: Utf8Offset) -> Option<Hover> {
    let facts = ctx.session.body_facts(ctx.file, offset);
    let inferred = facts.as_ref().and_then(|facts| {
        let relative = offset.checked_sub(facts.base)?;
        facts
            .inference
            .expr_types
            .iter()
            .filter(|(range, _, _)| range.contains(relative))
            .min_by_key(|(range, _, _)| range.end().as_u32() - range.start().as_u32())
            .and_then(|(range, ty, nullness)| {
                Some((
                    Utf8Range::new(
                        facts.base.checked_add(range.start())?,
                        facts.base.checked_add(range.end())?,
                    ),
                    ty,
                    nullness,
                ))
            })
    });
    let resolution = ctx.session.symbol_at(ctx.file, offset);
    let (range, signature, doc) = if let Some(resolution) = resolution {
        let (signature, doc) = match resolution.target {
            NavigationTarget::Source { file, range } => {
                let (signature, doc_range) = declaration(
                    ctx.session.decl_shape(file),
                    ctx.session.source_map(file),
                    range,
                )
                .or_else(|| {
                    let method = ctx.session.called_method(ctx.file, resolution.range)?;
                    let anchor = range.slice(ctx.session.text(file))?;
                    Some((
                        format!(
                            "{} /* synthesized by {anchor} */",
                            crate::completion::method_detail(ctx.session.method_shape(method))
                        ),
                        None,
                    ))
                })?;
                let text = ctx.session.text(file);
                let doc = doc_range.and_then(|r| {
                    text.get(r.start().as_usize()..r.end().as_usize())
                        .map(javadoc::markdown)
                });
                (signature, doc)
            }
            NavigationTarget::Binary {
                class_name,
                signature,
            } => {
                let target =
                    crate::external_sources::resolve(ctx, &class_name, signature.as_deref());
                let resolved = target.and_then(|target| {
                    let text = std::fs::read_to_string(target.path).ok()?;
                    let parsed = jux_syntax::parse(&text, jux_syntax::ParseMode::Chameleon);
                    let (shape, map, _) = jux_stub::extract(&parsed.syntax(), &text);
                    let (signature, doc_range) = declaration(&shape, &map, target.range)?;
                    let doc = doc_range.and_then(|r| {
                        text.get(r.start().as_usize()..r.end().as_usize())
                            .map(javadoc::markdown)
                    });
                    Some((signature, doc))
                });
                resolved.unwrap_or_else(|| {
                    (
                        signature.map_or(class_name.clone(), |s| format!("{class_name}.{s}")),
                        None,
                    )
                })
            }
        };
        (resolution.range, signature, doc)
    } else {
        let (range, ty, _) = inferred?;
        (range, ty.clone(), None)
    };
    let mut markdown = format!("```java\n{signature}\n```");
    if let Some((_, ty, nullness)) = inferred {
        let _ = write!(markdown, "\n\nType: `{ty}`  \nNullness: `{nullness:?}`");
    }
    if let Some(doc) = doc.filter(|d| !d.is_empty()) {
        markdown.push_str("\n\n");
        markdown.push_str(&doc);
    }
    Some(Hover { range, markdown })
}

//! Context-sensitive completion and postfix snippets.

use crate::{Context, Edit};
use jux_base::{Utf8Offset, Utf8Range};
use jux_stub::{MethodDeclShape, TypeDeclShape};

/// A completion item and its edits.
#[derive(Debug, Clone)]
pub struct Completion {
    /// Displayed name.
    pub label: String,
    /// Human-readable type or origin.
    pub detail: String,
    /// LSP completion kind.
    pub kind: u32,
    /// Replacement edit.
    pub edit: Edit,
    /// Import edits applied with the replacement.
    pub additional_edits: Vec<Edit>,
    /// Whether replacement text is an LSP snippet.
    pub snippet: bool,
    /// Stable ranking key.
    pub sort_text: String,
    /// Whether the declaration is deprecated.
    pub deprecated: bool,
}

fn range(start: usize, end: usize) -> Utf8Range {
    Utf8Range::new(
        Utf8Offset::try_from_usize(start).expect("source offsets fit u32"),
        Utf8Offset::try_from_usize(end).expect("source offsets fit u32"),
    )
}

fn identifier(c: char) -> bool {
    c == '_' || c == '$' || unicode_ident::is_xid_continue(c)
}
fn prefix_start(text: &str, end: usize) -> usize {
    text[..end]
        .char_indices()
        .rev()
        .find(|(_, c)| !identifier(*c))
        .map_or(0, |(i, c)| i + c.len_utf8())
}
fn matches(name: &str, prefix: &str) -> Option<u8> {
    if prefix.is_empty() || name.starts_with(prefix) {
        return Some(0);
    }
    if name.to_lowercase().starts_with(&prefix.to_lowercase()) {
        return Some(1);
    }
    let mut chars = prefix.chars().flat_map(char::to_lowercase);
    let mut wanted = chars.next();
    for (i, c) in name.chars().enumerate() {
        if (i == 0 || c.is_uppercase()) && wanted == c.to_lowercase().next() {
            wanted = chars.next();
        }
    }
    wanted.is_none().then_some(2)
}
fn simple(ty: &str) -> &str {
    ty.split('<')
        .next()
        .unwrap_or(ty)
        .rsplit('.')
        .next()
        .unwrap_or(ty)
        .trim()
}
fn deprecated(annotations: &[String]) -> bool {
    annotations.iter().any(|a| a.contains("Deprecated"))
}
fn primitive(name: &str) -> &str {
    match name {
        "Boolean" => "boolean",
        "Byte" => "byte",
        "Short" => "short",
        "Character" => "char",
        "Integer" => "int",
        "Long" => "long",
        "Float" => "float",
        "Double" => "double",
        _ => name,
    }
}

pub(crate) fn assignable(ctx: &Context<'_>, from: &str, to: &str) -> bool {
    let from = simple(from);
    let to = simple(to);
    if from.is_empty() || to.is_empty() {
        return false;
    }
    if from == to {
        return true;
    }
    let primitive_from = primitive(from);
    let primitive_to = primitive(to);
    if primitive_from == primitive_to {
        return true;
    }
    if from == "null" {
        return !matches!(
            to,
            "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
        );
    }
    if matches!(
        (from, to),
        ("String", "CharSequence" | "Serializable" | "Comparable")
            | (
                "Byte" | "Short" | "Integer" | "Long" | "Float" | "Double",
                "Number" | "Serializable" | "Comparable"
            )
    ) {
        return true;
    }
    if match primitive_from {
        "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
        "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
        "int" => matches!(to, "long" | "float" | "double"),
        "long" => matches!(to, "float" | "double"),
        "float" => to == "double",
        _ => false,
    } {
        return true;
    }
    if to == "Object" && from != "void" {
        return true;
    }
    if matches!(
        primitive_from,
        "byte" | "short" | "int" | "long" | "float" | "double"
    ) && matches!(to, "Number" | "Serializable" | "Comparable")
    {
        return true;
    }
    if from.ends_with("[]") && matches!(to, "Cloneable" | "Serializable") {
        return true;
    }
    let mut pending = vec![from.to_owned()];
    let mut seen = std::collections::HashSet::new();
    while let Some(current) = pending.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        for decl in types_for(ctx, &current) {
            for parent in decl.extends.iter().chain(&decl.implements) {
                if simple(parent) == to {
                    return true;
                }
                pending.push(simple(parent).to_owned());
            }
        }
    }
    false
}
fn import_edit(ctx: &Context<'_>, fqn: &str) -> Option<Edit> {
    let shape = ctx.session.decl_shape(ctx.file);
    let (package, _) = fqn.rsplit_once('.')?;
    if package == "java.lang"
        || shape.package.as_deref() == Some(package)
        || shape
            .imports
            .iter()
            .any(|i| !i.is_static && (i.path == fqn || (i.wildcard && i.path == package)))
    {
        return None;
    }
    let text = ctx.session.text(ctx.file);
    let map = ctx.session.source_map(ctx.file);
    for (i, import) in shape.imports.iter().enumerate() {
        if !import.is_static && import.path.as_str() > fqn {
            let pos = map
                .import_spans
                .get(i)?
                .declaration_range
                .start()
                .as_usize();
            return Some(Edit {
                range: range(pos, pos),
                text: format!("import {fqn};\n"),
            });
        }
    }
    if let Some((i, _)) = shape
        .imports
        .iter()
        .enumerate()
        .rev()
        .find(|(_, i)| !i.is_static)
    {
        let pos = map.import_spans.get(i)?.declaration_range.end().as_usize();
        return Some(Edit {
            range: range(pos, pos),
            text: format!("\nimport {fqn};"),
        });
    }
    if let Some(first) = map.import_spans.first() {
        let pos = first.declaration_range.start().as_usize();
        return Some(Edit {
            range: range(pos, pos),
            text: format!("import {fqn};\n\n"),
        });
    }
    if let Some(package) = text
        .find("package ")
        .and_then(|p| text[p..].find(';').map(|n| p + n + 1))
    {
        return Some(Edit {
            range: range(package, package),
            text: format!("\n\nimport {fqn};"),
        });
    }
    Some(Edit {
        range: range(0, 0),
        text: format!("import {fqn};\n\n"),
    })
}

fn owner<'a>(ctx: &'a Context<'_>, offset: Utf8Offset) -> Option<&'a TypeDeclShape> {
    let map = ctx.session.source_map(ctx.file);
    let shape = ctx.session.decl_shape(ctx.file);
    map.type_spans
        .iter()
        .enumerate()
        .rev()
        .find(|(_, span)| span.full_range.start() <= offset && offset <= span.full_range.end())
        .and_then(|(i, _)| shape.types.get(i))
}

/// Finds source or binary declarations for a type spelling in the current view.
pub(crate) fn types_for(ctx: &Context<'_>, ty: &str) -> Vec<TypeDeclShape> {
    let name = simple(ty).trim_end_matches("[]");
    let mut result = Vec::new();
    for file in ctx.session.files() {
        for decl in &ctx.session.decl_shape(file).types {
            if decl.name == name {
                if let Some(class) = ctx.session.class(file, &decl.name) {
                    result.push(class.declaration.clone());
                } else {
                    result.push(decl.clone());
                }
            }
            if let Some(class) = ctx.session.class(file, &decl.name) {
                result.extend(
                    class
                        .nested_types
                        .iter()
                        .map(|nested| nested.declaration.clone())
                        .filter(|nested| nested.name == name),
                );
            }
        }
    }
    if let Some(index) = ctx.index
        && let Some(candidates) = index.stubs.short_names.get(name)
    {
        for candidate in candidates {
            if matches!(candidate.origin, jux_stub::ClassOrigin::Binary { .. })
                && let Some(class) = ctx.session.binary_shape(ctx.file, &candidate.fqn)
            {
                result.push(class.as_ref().clone());
            }
        }
    }
    result
}

fn context_type(decl: &TypeDeclShape, annotation: bool, constructing: bool) -> bool {
    (!annotation || decl.kind == jux_stub::TypeKind::Annotation)
        && (!constructing
            || matches!(
                decl.kind,
                jux_stub::TypeKind::Class | jux_stub::TypeKind::Record
            ))
}

pub(crate) fn hierarchy(ctx: &Context<'_>, ty: &str) -> Vec<TypeDeclShape> {
    let mut pending = vec![ty.to_owned()];
    let mut seen = std::collections::HashSet::new();
    let mut declarations = Vec::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        for decl in types_for(ctx, &name) {
            pending.extend(decl.extends.iter().chain(&decl.implements).cloned());
            declarations.push(decl);
        }
    }
    declarations
}

pub(crate) fn receiver_type(ctx: &Context<'_>, end: usize, receiver: &str) -> Option<String> {
    let offset = Utf8Offset::try_from_usize(end).ok()?;
    if receiver == "this" {
        return owner(ctx, offset).map(|o| o.name.clone());
    }
    if let Some(facts) = ctx.session.body_facts(ctx.file, offset) {
        if let Some((_, ty)) = facts.locals.iter().rev().find(|(name, _)| name == receiver) {
            return Some(ty.clone());
        }
        let relative = end.checked_sub(facts.base.as_usize())?;
        if let Some((_, ty, _)) = facts
            .inference
            .expr_types
            .iter()
            .filter(|(r, _, _)| r.end().as_usize() == relative)
            .min_by_key(|(r, _, _)| r.start())
        {
            return Some(ty.clone());
        }
    }
    if let Some(owner) = owner(ctx, offset)
        && let Some(field) = owner.fields.iter().find(|f| f.name == receiver)
    {
        return Some(field.ty.clone());
    }
    Some(receiver.to_owned())
}

fn expression_start(text: &str, end: usize) -> usize {
    let mut depth = 0_i32;
    for (i, c) in text[..end].char_indices().rev() {
        match c {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            ';' | '{' | '}' | '\n' | '=' | ',' if depth == 0 => return i + c.len_utf8(),
            c if c.is_whitespace() && depth == 0 => return i + c.len_utf8(),
            _ => {}
        }
    }
    0
}

/// Completes Java declarations, expressions, imports and postfix templates.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "candidate collection shares one ranking and edit builder across contexts"
)]
pub fn complete(ctx: &Context<'_>, offset: Utf8Offset) -> (Vec<Completion>, bool) {
    let text = ctx.session.text(ctx.file);
    let end = offset.as_usize();
    if end > text.len() || !text.is_char_boundary(end) {
        return (Vec::new(), false);
    }
    let start = prefix_start(text, end);
    let prefix = &text[start..end];
    let before = &text[..start];
    let dot = before.strip_suffix('.');
    let line = before.rsplit('\n').next().unwrap_or(before).trim_start();
    let importing = line.starts_with("import ");
    let annotation = before.ends_with('@');
    let constructing = before.split_whitespace().last() == Some("new");
    let expected = ctx
        .session
        .body_facts(ctx.file, offset)
        .and_then(|f| f.expected_type);
    let mut incomplete = ctx.index.is_none();
    let mut items = Vec::new();
    let mut push = |label: String,
                    detail: String,
                    kind: u32,
                    insert: String,
                    replace: Utf8Range,
                    extra: Vec<Edit>,
                    snippet: bool,
                    distance: u8,
                    ty: &str,
                    dep: bool| {
        if let Some(matched) = matches(&label, prefix) {
            let assign = u8::from(expected.as_deref().is_some_and(|e| !assignable(ctx, ty, e)));
            let sort_text = format!(
                "{assign}{distance}{matched}{}{}",
                u8::from(dep),
                label.to_lowercase()
            );
            items.push(Completion {
                label,
                detail,
                kind,
                edit: Edit {
                    range: replace,
                    text: insert,
                },
                additional_edits: extra,
                snippet,
                sort_text,
                deprecated: dep,
            });
        }
    };
    let replacement = range(start, end);
    if let Some(dot_text) = dot.filter(|_| !importing) {
        let receiver_end = dot_text.len();
        let expr_start = expression_start(text, receiver_end);
        let expr = &text[expr_start..receiver_end];
        if !expr.is_empty() {
            let ty = receiver_type(ctx, receiver_end, expr).unwrap_or_default();
            let static_access =
                expr.chars().next().is_some_and(char::is_uppercase) && expr.chars().all(identifier);
            let declarations = hierarchy(ctx, &ty);
            let iterable = ty.ends_with("[]")
                || matches!(simple(&ty), "Iterable" | "Collection" | "List" | "Set")
                || declarations.iter().any(|decl| {
                    matches!(
                        decl.name.as_str(),
                        "Iterable" | "Collection" | "List" | "Set"
                    )
                });
            for decl in declarations {
                let source = ctx.session.files().find_map(|file| {
                    let original = ctx
                        .session
                        .decl_shape(file)
                        .types
                        .iter()
                        .find(|d| d.name == decl.name)?;
                    ctx.session
                        .class(file, &original.name)
                        .map(|class| (original, class))
                });
                for (i, field) in decl.fields.iter().enumerate() {
                    if static_access && !field.modifiers.split_whitespace().any(|m| m == "static") {
                        continue;
                    }
                    let detail = source.map_or_else(
                        || field.ty.clone(),
                        |(original, class)| {
                            origin_detail(
                                original,
                                class.field_origins.get(i).copied().flatten(),
                                &field.ty,
                            )
                        },
                    );
                    push(
                        field.name.clone(),
                        detail,
                        5,
                        field.name.clone(),
                        replacement,
                        vec![],
                        false,
                        1,
                        &field.ty,
                        deprecated(&field.annotations),
                    );
                }
                for (i, method) in decl.methods.iter().enumerate() {
                    if method.constructor
                        || (static_access
                            && !method.modifiers.split_whitespace().any(|m| m == "static"))
                    {
                        continue;
                    }
                    let detail = source.map_or_else(
                        || method_detail(method),
                        |(original, class)| {
                            origin_detail(
                                original,
                                class.method_origins.get(i).copied().flatten(),
                                &method_detail(method),
                            )
                        },
                    );
                    push(
                        method.name.clone(),
                        detail,
                        2,
                        format!("{}($0)", method.name),
                        replacement,
                        vec![],
                        true,
                        1,
                        &method.return_type,
                        deprecated(&method.annotations),
                    );
                }
                if static_access && let Some((_, class)) = source {
                    for nested in &class.nested_types {
                        let nested = &nested.declaration;
                        push(
                            nested.name.clone(),
                            "lombok builder".into(),
                            7,
                            nested.name.clone(),
                            replacement,
                            vec![],
                            false,
                            1,
                            &nested.name,
                            false,
                        );
                    }
                }
            }
            if !static_access {
                let expr = expr
                    .replace('\\', "\\\\")
                    .replace('$', "\\$")
                    .replace('}', "\\}");
                let templates = [
                    ("var", format!("var ${{1:value}} = {expr};")),
                    ("if", format!("if ({expr}) {{\n    $0\n}}")),
                    ("not", format!("!{expr}")),
                    ("nn", format!("if ({expr} != null) {{\n    $0\n}}")),
                    ("null", format!("if ({expr} == null) {{\n    $0\n}}")),
                    ("return", format!("return {expr};")),
                ];
                for (name, insert) in templates {
                    push(
                        name.into(),
                        "postfix template".into(),
                        15,
                        insert,
                        range(expr_start, end),
                        vec![],
                        true,
                        3,
                        "",
                        false,
                    );
                }
                if iterable {
                    push(
                        "for".into(),
                        "postfix template".into(),
                        15,
                        format!("for (var ${{1:item}} : {expr}) {{\n    $0\n}}"),
                        range(expr_start, end),
                        vec![],
                        true,
                        3,
                        "",
                        false,
                    );
                }
            }
        }
    } else if !importing && !annotation && !constructing {
        if let Some(facts) = ctx.session.body_facts(ctx.file, offset) {
            for (name, ty) in &facts.locals {
                push(
                    name.clone(),
                    ty.clone(),
                    6,
                    name.clone(),
                    replacement,
                    vec![],
                    false,
                    0,
                    ty,
                    false,
                );
            }
        }
        if let Some(decl) = owner(ctx, offset) {
            let augmented = ctx.session.class(ctx.file, &decl.name);
            let d = augmented.map_or(decl, |c| &c.declaration);
            for (i, field) in d.fields.iter().enumerate() {
                let origin = augmented
                    .and_then(|c| c.field_origins.get(i))
                    .and_then(|o| *o);
                let detail = origin_detail(decl, origin, &field.ty);
                push(
                    field.name.clone(),
                    detail,
                    5,
                    field.name.clone(),
                    replacement,
                    vec![],
                    false,
                    1,
                    &field.ty,
                    deprecated(&field.annotations),
                );
            }
            for (i, method) in d.methods.iter().enumerate().filter(|(_, m)| !m.constructor) {
                let origin = augmented
                    .and_then(|c| c.method_origins.get(i))
                    .and_then(|o| *o);
                let detail = origin_detail(decl, origin, &method_detail(method));
                push(
                    method.name.clone(),
                    detail,
                    2,
                    format!("{}($0)", method.name),
                    replacement,
                    vec![],
                    true,
                    1,
                    &method.return_type,
                    deprecated(&method.annotations),
                );
            }
        }
    }
    if dot.is_none() || importing {
        if ctx.index.is_none() && !importing {
            for decl in &ctx.session.decl_shape(ctx.file).types {
                if !context_type(decl, annotation, constructing) {
                    continue;
                }
                push(
                    decl.name.clone(),
                    "local type".into(),
                    7,
                    decl.name.clone(),
                    replacement,
                    vec![],
                    false,
                    1,
                    &decl.name,
                    deprecated(&decl.annotations),
                );
            }
        }
        let mut remaining = 32;
        if let Some(index) = ctx.index {
            for (name, candidates) in &index.stubs.short_names {
                if matches(name, prefix).is_none() {
                    continue;
                }
                for candidate in candidates {
                    if !importing && (annotation || constructing) {
                        if matches!(candidate.origin, jux_stub::ClassOrigin::Binary { .. })
                            && name != prefix
                        {
                            if remaining == 0 {
                                incomplete = true;
                                continue;
                            }
                            remaining -= 1;
                        }
                        let eligible = match &candidate.origin {
                            jux_stub::ClassOrigin::Source { file, index } => ctx
                                .session
                                .decl_shape(*file)
                                .types
                                .get(*index as usize)
                                .is_some_and(|decl| context_type(decl, annotation, constructing)),
                            jux_stub::ClassOrigin::Binary { .. } => ctx
                                .session
                                .binary_shape(ctx.file, &candidate.fqn)
                                .is_some_and(|class| {
                                    context_type(&class, annotation, constructing)
                                }),
                        };
                        if !eligible {
                            continue;
                        }
                    }
                    if importing {
                        let path = line
                            .trim_start_matches("import ")
                            .trim_start_matches("static ");
                        let qualified = format!("{path}{prefix}");
                        if candidate.fqn.starts_with(&qualified) {
                            let remainder = &candidate.fqn[path.len()..];
                            push(
                                name.clone(),
                                candidate.fqn.clone(),
                                7,
                                remainder.to_owned(),
                                replacement,
                                vec![],
                                false,
                                2,
                                name,
                                false,
                            );
                        }
                    } else {
                        let shape = ctx.session.decl_shape(ctx.file);
                        let conflict = shape.imports.iter().any(|import| {
                            !import.is_static
                                && !import.wildcard
                                && import.path != candidate.fqn
                                && import.path.rsplit('.').next() == Some(name.as_str())
                        }) || shape.types.iter().any(|decl| {
                            decl.name == *name
                                && candidate.fqn
                                    != format!(
                                        "{}.{}",
                                        shape.package.as_deref().unwrap_or_default(),
                                        name
                                    )
                        });
                        let extra = if conflict {
                            Vec::new()
                        } else {
                            import_edit(ctx, &candidate.fqn).into_iter().collect()
                        };
                        push(
                            name.clone(),
                            candidate.fqn.clone(),
                            7,
                            if conflict {
                                candidate.fqn.clone()
                            } else {
                                name.clone()
                            },
                            replacement,
                            extra,
                            false,
                            2,
                            name,
                            false,
                        );
                    }
                }
            }
        }
    }
    items.sort_by(|a, b| {
        a.sort_text
            .cmp(&b.sort_text)
            .then_with(|| a.detail.cmp(&b.detail))
    });
    items.dedup_by(|a, b| a.label == b.label && a.detail == b.detail && a.edit.text == b.edit.text);
    (items, incomplete)
}

fn origin_detail(
    decl: &TypeDeclShape,
    origin: Option<jux_augment::SyntheticOrigin>,
    detail: &str,
) -> String {
    let Some(origin) = origin else {
        return detail.to_owned();
    };
    if matches!(origin.trigger_decl, jux_augment::TriggerDecl::Component(_)) {
        return format!("{detail} · record component");
    }
    let annotations = match origin.trigger_decl {
        jux_augment::TriggerDecl::Type | jux_augment::TriggerDecl::Component(_) => {
            &decl.annotations
        }
        jux_augment::TriggerDecl::Field(i) => decl
            .fields
            .get(i as usize)
            .map_or(&decl.annotations, |f| &f.annotations),
        jux_augment::TriggerDecl::Method(i) => decl
            .methods
            .get(i as usize)
            .map_or(&decl.annotations, |m| &m.annotations),
    };
    let annotation = origin
        .annotation_idx
        .and_then(|i| annotations.get(i as usize))
        .map_or("Lombok", String::as_str);
    format!("{detail} · lombok {annotation}")
}

pub(crate) fn method_detail(method: &MethodDeclShape) -> String {
    let params = method
        .params
        .iter()
        .map(|p| format!("{} {}", p.ty, p.name))
        .collect::<Vec<_>>()
        .join(", ");
    if method.return_type.is_empty() {
        format!("{}({params})", method.name)
    } else {
        format!("{}({params}): {}", method.name, method.return_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::Arc,
    };

    #[test]
    fn source_type_completion_has_import_edit() {
        let mut host = jux_sema::AnalysisHost::default();
        let module = host.add_module(jux_sema::CompilationView::default());
        let source = "package app;\nclass Main { Arr }";
        let file = host.add_file(module, PathBuf::from("/test/Main.java"), Arc::from(source));
        host.add_file(
            module,
            PathBuf::from("/test/ArrayThing.java"),
            Arc::from("package other; public class ArrayThing {}"),
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let mut index = crate::Index::build(&session);
        Arc::make_mut(&mut index.stubs).insert_class(
            "external.ArrayBinary",
            jux_stub::ClassOrigin::Binary {
                path: PathBuf::from("/test/library.jar"),
                name: "external/ArrayBinary".into(),
            },
        );
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: Some(&index),
            archives: &archives,
            cache: Path::new("/tmp"),
        };
        let offset =
            Utf8Offset::try_from_usize(source.find("Arr").expect("prefix") + 3).expect("offset");
        let (items, _) = complete(&ctx, offset);
        let item = items
            .iter()
            .find(|item| item.label == "ArrayThing")
            .expect("type candidate");
        assert_eq!(item.edit.text, "ArrayThing");
        assert_eq!(
            item.additional_edits[0].text,
            "\n\nimport other.ArrayThing;"
        );
        let binary = items
            .iter()
            .find(|item| item.label == "ArrayBinary")
            .expect("binary type candidate");
        assert_eq!(
            binary.additional_edits[0].text,
            "\n\nimport external.ArrayBinary;"
        );
    }

    #[test]
    fn postfix_replaces_expression_and_trigger() {
        let mut host = jux_sema::AnalysisHost::default();
        let module = host.add_module(jux_sema::CompilationView::default());
        let source = "class Main { void f() { value.var } }";
        let file = host.add_file(module, PathBuf::from("/test/Main.java"), Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: Path::new("/tmp"),
        };
        let end = source.find(".var").expect("trigger") + 4;
        let (items, _) = complete(&ctx, Utf8Offset::try_from_usize(end).expect("offset"));
        let item = items
            .iter()
            .find(|item| item.label == "var")
            .expect("postfix");
        assert_eq!(item.edit.range.slice(source), Some("value.var"));
        assert_eq!(item.edit.text, "var ${1:value} = value;");
    }
}

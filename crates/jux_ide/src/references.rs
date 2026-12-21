//! Semantically verified workspace references.

use jux_base::{Utf8Offset, Utf8Range};
use jux_sema::NavigationTarget;
use jux_sema::locals::{binding, is_local_use, local_declarations};
use jux_syntax::{SyntaxElement, SyntaxKind};

use crate::{Context, Target};

/// Finds occurrences that resolve to the same source or binary declaration.
#[must_use]
pub fn references(ctx: &Context<'_>, offset: Utf8Offset, include_declaration: bool) -> Vec<Target> {
    if let Some((declaration, occurrences)) = local_references(ctx, offset) {
        return occurrences
            .into_iter()
            .filter(|range| include_declaration || *range != declaration)
            .map(|range| Target {
                path: ctx.session.path(ctx.file).to_path_buf(),
                range,
            })
            .collect();
    }
    let Some(symbol) = ctx.session.symbol_at(ctx.file, offset) else {
        return Vec::new();
    };
    let canonical = ctx
        .session
        .accessor_at(ctx.file, symbol.range)
        .unwrap_or(symbol.target);
    let Some(name) = symbol.range.slice(ctx.session.text(ctx.file)) else {
        return Vec::new();
    };
    let mut names = vec![name];
    let mut targets = vec![canonical.clone()];
    if let NavigationTarget::Source { file, range } = &canonical {
        accessor_names(ctx, *file, *range, &mut names);
        if let Some(family) = ctx.session.override_family(*file, *range) {
            for (member_file, member_range) in family {
                let member = NavigationTarget::Source {
                    file: member_file,
                    range: member_range,
                };
                if !targets.contains(&member) {
                    targets.push(member);
                }
            }
        }
        let shape = ctx.session.decl_shape(*file);
        let map = ctx.session.source_map(*file);
        for (i, ty) in shape.types.iter().enumerate() {
            if map
                .type_spans
                .get(i)
                .is_some_and(|span| span.name_range == *range)
                && let Some(spans) = map.method_spans.get(i)
            {
                for (method, span) in ty.methods.iter().zip(spans) {
                    if method.constructor {
                        targets.push(NavigationTarget::Source {
                            file: *file,
                            range: span.name_range,
                        });
                    }
                }
            }
        }
    }
    let mut result = Vec::new();
    for file in ctx.session.files() {
        if ctx
            .index
            .and_then(|index| index.filters.get(&file))
            .is_some_and(|filter| !names.iter().any(|name| filter.contains(name)))
        {
            continue;
        }
        let parse = ctx.session.parse(file);
        for token in parse
            .syntax()
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
        {
            if token.kind() != SyntaxKind::Ident || !names.contains(&token.text()) {
                continue;
            }
            let range = token.text_range();
            if ctx.session.accessor_at(file,range).or_else(|| ctx.session.symbol_at(file, range.start()).map(|candidate| candidate.target)).is_some_and(|target| targets.contains(&target))
                && (include_declaration
                    || !targets.iter().any(|target| matches!(target, NavigationTarget::Source { file: declaration_file, range: declaration_range } if *declaration_file == file && *declaration_range == range)))
            {
                result.push(Target {
                    path: ctx.session.path(file).to_path_buf(),
                    range,
                });
            }
        }
    }
    result.sort_by(|a, b| a.path.cmp(&b.path).then(a.range.cmp(&b.range)));
    result.dedup_by(|a, b| a.path == b.path && a.range == b.range);
    result
}

pub(crate) fn local_references(
    ctx: &Context<'_>,
    offset: Utf8Offset,
) -> Option<(Utf8Range, Vec<Utf8Range>)> {
    let parse = ctx.session.parse(ctx.file);
    let root = parse.syntax();
    let locals = local_declarations(&root);
    let token = root
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|token| token.kind() == SyntaxKind::Ident && token.text_range().contains(offset))?;
    let selected = locals
        .iter()
        .find(|local| local.declaration == token.text_range())
        .or_else(|| {
            (is_local_use(&token))
                .then(|| binding(&locals, token.text(), offset))
                .flatten()
        })?;
    let declaration = selected.declaration;
    let mut occurrences = vec![declaration];
    for candidate in root
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
    {
        if candidate.kind() != SyntaxKind::Ident
            || candidate.text() != selected.name
            || !is_local_use(&candidate)
        {
            continue;
        }
        if binding(&locals, candidate.text(), candidate.text_range().start())
            .is_some_and(|local| local.declaration == declaration)
        {
            occurrences.push(candidate.text_range());
        }
    }
    occurrences.sort();
    occurrences.dedup();
    Some((declaration, occurrences))
}

pub(crate) fn local_name_conflicts(
    ctx: &Context<'_>,
    declaration: Utf8Range,
    name: &str,
) -> Option<Utf8Range> {
    let parse = ctx.session.parse(ctx.file);
    let root = parse.syntax();
    let locals = local_declarations(&root);
    let selected = locals
        .iter()
        .find(|local| local.declaration == declaration)?;
    root.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|token| {
            token.kind() == SyntaxKind::Ident
                && token.text() == name
                && selected.scope.contains(token.text_range().start())
                && token.text_range().start() >= selected.visible_from
        })
        .map(|token| token.text_range())
}

fn accessor_names<'a>(
    ctx: &Context<'a>,
    file: jux_base::FileId,
    range: Utf8Range,
    names: &mut Vec<&'a str>,
) {
    if let Some((owner, field)) = ctx
        .session
        .source_map(file)
        .field_spans
        .iter()
        .enumerate()
        .find_map(|(i, fields)| {
            fields
                .iter()
                .position(|s| s.name_range == range)
                .map(|f| (i, f))
        })
    {
        let ty = &ctx.session.decl_shape(file).types[owner];
        names.push(&ty.fields[field].name);
        if let Some(class) = ctx.session.class(file, &ty.name) {
            names.extend(
                class
                    .accessors
                    .iter()
                    .filter(|(_, f)| *f == field)
                    .map(|(m, _)| class.declaration.methods[*m].name.as_str()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use jux_base::Utf8Offset;
    use jux_sema::locals::{binding, local_declarations};
    use jux_syntax::{ParseMode, parse};

    #[test]
    fn local_bindings_respect_block_scope_and_declaration_order() {
        let text = "class A { void f(int p) { int x = p; { int y = x; } int z = x; } void g(int x) { x++; } }";
        let root = parse(text, ParseMode::Full).syntax();
        let locals = local_declarations(&root);
        let inside =
            Utf8Offset::try_from_usize(text.find("y = x").expect("inner use") + 4).expect("offset");
        let outside =
            Utf8Offset::try_from_usize(text.find("z = x").expect("outer use") + 4).expect("offset");
        let second =
            Utf8Offset::try_from_usize(text.rfind("x++").expect("second method")).expect("offset");
        let first_binding = binding(&locals, "x", inside).expect("first local");
        assert_eq!(
            binding(&locals, "x", outside).map(|local| local.declaration),
            Some(first_binding.declaration)
        );
        assert_ne!(
            binding(&locals, "x", second).map(|local| local.declaration),
            Some(first_binding.declaration)
        );
        assert!(binding(&locals, "y", outside).is_none());
        assert!(binding(&locals, "p", outside).is_some());
    }
}

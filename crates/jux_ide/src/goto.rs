//! Semantic navigation within the workspace and into binary dependencies.

use crate::{Context, Target, external_sources};
use jux_base::{Utf8Offset, Utf8Range};
use jux_sema::NavigationTarget;

fn project(ctx: &Context<'_>, target: &NavigationTarget) -> Option<Target> {
    match target {
        NavigationTarget::Source { file, range } => Some(Target {
            path: ctx.session.path(*file).to_path_buf(),
            range: *range,
        }),
        NavigationTarget::Binary {
            class_name,
            signature,
        } => external_sources::resolve(ctx, class_name, signature.as_deref()),
    }
}

/// Returns the declaration selected at the cursor.
#[must_use]
pub fn goto_definition(ctx: &Context<'_>, offset: Utf8Offset) -> Vec<Target> {
    if let Some((range, _)) = crate::references::local_references(ctx, offset) {
        return vec![Target {
            path: ctx.session.path(ctx.file).to_path_buf(),
            range,
        }];
    }
    ctx.session
        .symbol_at(ctx.file, offset)
        .and_then(|s| project(ctx, &s.target))
        .into_iter()
        .collect()
}

fn declaration_type(ctx: &Context<'_>, file: jux_base::FileId, range: Utf8Range) -> Option<String> {
    let shape = ctx.session.decl_shape(file);
    let map = ctx.session.source_map(file);
    for (i, ty) in shape.types.iter().enumerate() {
        if map.type_spans.get(i)?.name_range == range {
            return Some(ty.name.clone());
        }
        for (j, field) in ty.fields.iter().enumerate() {
            if map.field_spans.get(i)?.get(j)?.name_range == range {
                return Some(field.ty.clone());
            }
        }
        for (j, method) in ty.methods.iter().enumerate() {
            if map.method_spans.get(i)?.get(j)?.name_range == range {
                return Some(method.return_type.clone());
            }
        }
        for (j, field) in ty.components.iter().enumerate() {
            if map.component_spans.get(i)?.get(j)?.name_range == range {
                return Some(field.ty.clone());
            }
        }
    }
    None
}

/// Returns the declaration of the selected symbol's declared type, when known.
#[must_use]
pub fn goto_type_definition(ctx: &Context<'_>, offset: Utf8Offset) -> Vec<Target> {
    if let Some(target) = ctx.session.type_definition(ctx.file, offset) {
        return project(ctx, &target).into_iter().collect();
    }
    let Some(symbol) = ctx.session.symbol_at(ctx.file, offset) else {
        return Vec::new();
    };
    let NavigationTarget::Source { file, range } = symbol.target else {
        let NavigationTarget::Binary {
            class_name,
            signature,
        } = symbol.target
        else {
            return Vec::new();
        };
        return binary_type_definition(ctx, &class_name, signature.as_deref())
            .into_iter()
            .collect();
    };
    let Some(ty) = declaration_type(ctx, file, range) else {
        return Vec::new();
    };
    let name = ty.split(['<', '[']).next().unwrap_or(&ty).trim();
    let simple = name.rsplit('.').next().unwrap_or(name);
    let shape = ctx.session.decl_shape(file);
    if !name.contains('.')
        && let Some((i, _)) = shape
            .types
            .iter()
            .enumerate()
            .find(|(_, ty)| ty.name == simple)
    {
        return ctx
            .session
            .source_map(file)
            .type_spans
            .get(i)
            .map(|span| Target {
                path: ctx.session.path(file).to_path_buf(),
                range: span.name_range,
            })
            .into_iter()
            .collect();
    }
    let Some(index) = ctx.index else {
        return Vec::new();
    };
    let candidates = index.stubs.short_names.get(simple).into_iter().flatten();
    let package = shape.package.as_deref().unwrap_or("");
    let mut matches: Vec<_> = candidates
        .filter(|candidate| {
            candidate.fqn == name
                || candidate.fqn == format!("{package}.{name}")
                || shape.imports.iter().any(|import| {
                    !import.is_static
                        && (import.path == candidate.fqn
                            || (import.wildcard
                                && candidate.fqn == format!("{}.{name}", import.path)))
                })
                || candidate.fqn == format!("java.lang.{name}")
        })
        .collect();
    matches.sort_by(|a, b| a.fqn.cmp(&b.fqn));
    matches.dedup_by(|a, b| a.fqn == b.fqn);
    if matches.len() != 1 {
        return Vec::new();
    }
    match &matches[0].origin {
        jux_stub::ClassOrigin::Source { file, index } => ctx
            .session
            .source_map(*file)
            .type_spans
            .get(*index as usize)
            .map(|span| Target {
                path: ctx.session.path(*file).to_path_buf(),
                range: span.name_range,
            })
            .into_iter()
            .collect(),
        jux_stub::ClassOrigin::Binary { .. } => {
            external_sources::resolve(ctx, &matches[0].fqn, None)
                .into_iter()
                .collect()
        }
    }
}

fn binary_type_definition(
    ctx: &Context<'_>,
    class: &str,
    signature: Option<&str>,
) -> Option<Target> {
    let Some(signature) = signature else {
        return external_sources::resolve(ctx, class, None);
    };
    let binary = ctx.session.resolve_binary_class(ctx.file, class)?;
    let name = signature.split('(').next().unwrap_or(signature);
    let ty = if let Some((_, params)) = signature.split_once('(') {
        let params = params.strip_suffix(')')?;
        binary
            .shape
            .methods
            .iter()
            .find(|method| {
                method.name == name
                    && method
                        .params
                        .iter()
                        .map(|p| p.ty.as_str())
                        .eq(params.split(',').map(str::trim).filter(|p| !p.is_empty()))
            })?
            .return_type
            .as_str()
    } else {
        binary
            .shape
            .fields
            .iter()
            .find(|field| field.name == name)?
            .ty
            .as_str()
    };
    let ty = ty.split(['<', '[']).next().unwrap_or(ty).trim();
    external_sources::resolve(ctx, ty, None)
        .or_else(|| external_sources::resolve(ctx, &format!("java.lang.{ty}"), None))
}

fn implementation_owner(
    map: &jux_stub::DeclSourceMap,
    range: Utf8Range,
) -> Option<(usize, Option<usize>)> {
    map.type_spans
        .iter()
        .position(|span| span.name_range == range)
        .map(|i| (i, None))
        .or_else(|| {
            map.method_spans
                .iter()
                .enumerate()
                .find_map(|(i, methods)| {
                    methods
                        .iter()
                        .position(|span| span.name_range == range)
                        .map(|j| (i, Some(j)))
                })
        })
}

/// Returns concrete workspace implementations verified by semantic hierarchy queries.
#[must_use]
pub fn goto_implementation(ctx: &Context<'_>, offset: Utf8Offset) -> Vec<Target> {
    let Some(index) = ctx.index else {
        return Vec::new();
    };
    let Some(symbol) = ctx.session.symbol_at(ctx.file, offset) else {
        return Vec::new();
    };
    let NavigationTarget::Source { file, range } = symbol.target else {
        return Vec::new();
    };
    let owner = implementation_owner(ctx.session.source_map(file), range);
    let Some((owner, method)) = owner else {
        return Vec::new();
    };
    let (Ok(owner), method) = (
        u32::try_from(owner),
        method.and_then(|m| u32::try_from(m).ok()),
    ) else {
        return Vec::new();
    };
    let mut candidates = std::collections::HashSet::new();
    candidates.extend(index.stubs.supertypes.values().flatten().copied());
    let mut targets = Vec::new();
    for (candidate_file, candidate_index) in candidates {
        if (candidate_file, candidate_index) == (file, owner)
            || !ctx
                .session
                .is_subtype(candidate_file, candidate_index, file, owner)
        {
            continue;
        }
        let shape = ctx.session.decl_shape(candidate_file);
        let candidate = &shape.types[candidate_index as usize];
        let map = ctx.session.source_map(candidate_file);
        if let Some(method) = method {
            for (candidate_method, declaration) in candidate.methods.iter().enumerate() {
                if declaration
                    .modifiers
                    .split_whitespace()
                    .any(|modifier| modifier == "abstract")
                {
                    continue;
                }
                let Ok(candidate_method) = u32::try_from(candidate_method) else {
                    continue;
                };
                if ctx.session.overrides(
                    candidate_file,
                    candidate_index,
                    candidate_method,
                    file,
                    owner,
                    method,
                ) && let Some(span) = map
                    .method_spans
                    .get(candidate_index as usize)
                    .and_then(|methods| methods.get(candidate_method as usize))
                {
                    targets.push(Target {
                        path: ctx.session.path(candidate_file).to_path_buf(),
                        range: span.name_range,
                    });
                }
            }
        } else if !candidate
            .modifiers
            .split_whitespace()
            .any(|modifier| modifier == "abstract")
            && !matches!(
                candidate.kind,
                jux_stub::TypeKind::Interface | jux_stub::TypeKind::Annotation
            )
            && let Some(span) = map.type_spans.get(candidate_index as usize)
        {
            targets.push(Target {
                path: ctx.session.path(candidate_file).to_path_buf(),
                range: span.name_range,
            });
        }
    }
    targets.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.range.start().cmp(&b.range.start()))
    });
    targets
}

#[cfg(test)]
mod tests {
    use super::{goto_definition, goto_implementation, goto_type_definition};
    use crate::{Context, Index};
    use jux_base::Utf8Offset;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::PathBuf, sync::Arc};

    #[test]
    fn field_type_definition_works_before_global_index() {
        let mut host = AnalysisHost::new(None);
        let module = host.add_module(CompilationView::default());
        let source = "package p; class Value {} class Holder { Value item; }";
        let file = host.add_file(
            module,
            PathBuf::from("/workspace/Holder.java"),
            Arc::from(source),
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: None,
            archives: &archives,
            cache: std::path::Path::new("/unused"),
        };
        let offset = Utf8Offset::try_from_usize(source.find("item").expect("field name"))
            .expect("small source");
        let targets = goto_type_definition(&ctx, offset);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].range.start().as_usize(),
            source.find("Value").expect("type name")
        );
    }

    #[test]
    fn navigation_finds_real_implementations_without_cross_package_name_collisions() {
        let mut host = AnalysisHost::new(None);
        let module = host.add_module(CompilationView::default());
        let source = "package p; interface Base { void go(); }";
        let base = host.add_file(
            module,
            PathBuf::from("/workspace/Base.java"),
            Arc::from(source),
        );
        host.add_file(
            module,
            PathBuf::from("/workspace/Child.java"),
            Arc::from("package p; class Child implements Base { public void go() {} }"),
        );
        host.add_file(
            module,
            PathBuf::from("/workspace/Other.java"),
            Arc::from("package other; class Other implements Base { public void go() {} }"),
        );
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let index = Index::build(&session);
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file: base,
            index: Some(&index),
            archives: &archives,
            cache: std::path::Path::new("/unused"),
        };
        let at = Utf8Offset::try_from_usize(source.find("Base").expect("base declaration"))
            .expect("small source");
        let definition = goto_definition(&ctx, at);
        assert_eq!(definition.len(), 1);
        let implementations = goto_implementation(&ctx, at);
        assert_eq!(implementations.len(), 1);
        assert_eq!(
            implementations[0].path,
            PathBuf::from("/workspace/Child.java")
        );
    }
}

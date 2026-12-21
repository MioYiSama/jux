//! Fail-closed semantic rename planning.

use std::path::PathBuf;

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_sema::NavigationTarget;
use jux_syntax::{SyntaxElement, SyntaxKind};
use thiserror::Error;

use crate::{Context, Edit, ReadinessStage, references};

/// A file's snapshot-relative edits and optional public-type file move.
#[derive(Debug, Clone)]
pub struct FileRenamePlan {
    /// Source file identity.
    pub file_id: FileId,
    /// SHA-256 of the snapshot text.
    pub expected_sha256: jux_base::Sha256Digest,
    /// Non-overlapping identifier edits.
    pub edits: Vec<Edit>,
    /// Destination for a public top-level type's source file.
    pub rename_file_to: Option<PathBuf>,
}

/// A rename that passed the semantic and workspace safety checks.
#[derive(Debug, Clone)]
pub struct ValidatedWorkspaceEdit {
    /// Affected files in deterministic path order.
    pub files: Vec<FileRenamePlan>,
}

/// A rename cannot be performed without risking an incorrect rewrite.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum RewriteDenialReason {
    /// The project model omits potentially affected sources or dependencies.
    #[error("incomplete project model: {gaps:?}")]
    IncompleteProjectModel {
        /// Descriptions of missing model inputs.
        gaps: Vec<String>,
    },
    /// The current revision has not finished global indexing.
    #[error("global index is warming up")]
    GlobalIndexWarmingUp,
    /// An open document no longer has the expected version.
    #[error("document version mismatch: {file:?}")]
    DocumentVersionMismatch {
        /// Changed document.
        file: FileId,
    },
    /// The replacement cannot be used as a Java identifier.
    #[error("invalid Java identifier: {new_name}")]
    InvalidIdentifier {
        /// Rejected replacement.
        new_name: String,
    },
    /// A declaration or visible binding conflicts with the replacement.
    #[error("name conflict at {file:?}:{range}: {detail}")]
    NameConflict {
        /// File containing the conflict.
        file: FileId,
        /// Conflicting location.
        range: Utf8Range,
        /// Human-readable reason.
        detail: String,
    },
    /// The declaration belongs to a read-only dependency.
    #[error("external target is read-only")]
    ExternalTargetReadOnly,
    /// The symbol cannot be rewritten with the available semantic evidence.
    #[error("the selected symbol cannot be safely renamed")]
    Unsupported,
    /// A potentially relevant occurrence could not be resolved.
    #[error("an occurrence could not be resolved safely")]
    Unresolved,
}

fn conflict(file: FileId, range: Utf8Range, detail: &str) -> RewriteDenialReason {
    RewriteDenialReason::NameConflict {
        file,
        range,
        detail: detail.to_owned(),
    }
}

/// Returns the selected identifier range when its declaration is writable.
#[must_use]
pub fn prepare_rename(ctx: &Context<'_>, offset: Utf8Offset) -> Option<Utf8Range> {
    if references::local_references(ctx, offset).is_some() {
        let parse = ctx.session.parse(ctx.file);
        return parse
            .syntax()
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .find(|token| token.kind() == SyntaxKind::Ident && token.text_range().contains(offset))
            .map(|token| token.text_range());
    }
    let symbol = ctx.session.symbol_at(ctx.file, offset)?;
    match symbol.target {
        NavigationTarget::Source { file, range } => {
            let selected = ctx
                .session
                .text(ctx.file)
                .get(symbol.range.start().as_usize()..symbol.range.end().as_usize())?;
            let declaration = ctx
                .session
                .text(file)
                .get(range.start().as_usize()..range.end().as_usize())?;
            (selected == declaration).then_some(symbol.range)
        }
        NavigationTarget::Binary { .. } => None,
    }
}

/// Returns `true` when `name` is a legal Java identifier for its syntactic role.
///
/// Reserved keywords are always rejected. Restricted `TypeIdentifier`
/// keywords (`record`, `sealed`, `permits`) are rejected only when `is_type`
/// is true, while module and switch contextual keywords remain usable for
/// types, methods, fields, and locals.
fn valid_identifier(name: &str, is_type: bool) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !jux_lexer::is_java_identifier_start(first)
        || !chars.all(|c| !c.is_control() && jux_lexer::is_java_identifier_part(c))
    {
        return false;
    }
    if matches!(
        name,
        "_" | "abstract"
            | "assert"
            | "boolean"
            | "break"
            | "byte"
            | "case"
            | "catch"
            | "char"
            | "class"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extends"
            | "final"
            | "finally"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "implements"
            | "import"
            | "instanceof"
            | "int"
            | "interface"
            | "long"
            | "native"
            | "new"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "return"
            | "short"
            | "static"
            | "strictfp"
            | "super"
            | "switch"
            | "synchronized"
            | "this"
            | "throw"
            | "throws"
            | "transient"
            | "try"
            | "void"
            | "volatile"
            | "while"
            | "true"
            | "false"
            | "null"
            | "var"
            | "yield"
    ) {
        return false;
    }
    !(is_type && matches!(name, "record" | "sealed" | "permits"))
}

fn normalized_param_type(param: &jux_stub::ParamShape) -> String {
    let mut ty: String = param.ty.split_whitespace().collect();
    if param.varargs {
        ty.push_str("[]");
    }
    ty
}

fn method_signature_matches(
    left: &jux_stub::MethodDeclShape,
    right: &jux_stub::MethodDeclShape,
) -> bool {
    left.params.len() == right.params.len()
        && left
            .params
            .iter()
            .zip(&right.params)
            .all(|(a, b)| normalized_param_type(a) == normalized_param_type(b))
}

/// Plans a rename against the immutable analysis snapshot.
///
/// # Errors
/// Returns an error when the model, identifiers, or semantic evidence are insufficient.
#[expect(
    clippy::too_many_lines,
    reason = "rename validates the complete workspace before producing any edits"
)]
pub fn rename(
    ctx: &Context<'_>,
    stage: ReadinessStage,
    offset: Utf8Offset,
    new_name: &str,
    gaps: &[String],
) -> Result<ValidatedWorkspaceEdit, RewriteDenialReason> {
    if !gaps.is_empty() || ctx.session.files().any(|f| !ctx.session.view(f).complete) {
        return Err(RewriteDenialReason::IncompleteProjectModel {
            gaps: gaps.to_vec(),
        });
    }
    if stage != ReadinessStage::GlobalIndexReady || ctx.index.is_none() {
        return Err(RewriteDenialReason::GlobalIndexWarmingUp);
    }
    if !valid_identifier(new_name, false) {
        return Err(RewriteDenialReason::InvalidIdentifier {
            new_name: new_name.to_owned(),
        });
    }
    if let Some((declaration, occurrences)) = references::local_references(ctx, offset) {
        if ctx
            .session
            .text(ctx.file)
            .get(declaration.start().as_usize()..declaration.end().as_usize())
            == Some(new_name)
        {
            return Ok(ValidatedWorkspaceEdit { files: Vec::new() });
        }
        if let Some(range) = references::local_name_conflicts(ctx, declaration, new_name) {
            return Err(conflict(
                ctx.file,
                range,
                "identifier would collide within the local scope",
            ));
        }
        let edits = occurrences
            .into_iter()
            .map(|range| Edit {
                range,
                text: new_name.to_owned(),
            })
            .collect();
        return Ok(ValidatedWorkspaceEdit {
            files: vec![FileRenamePlan {
                file_id: ctx.file,
                expected_sha256: jux_base::Sha256Digest::hash(
                    ctx.session.text(ctx.file).as_bytes(),
                ),
                edits,
                rename_file_to: None,
            }],
        });
    }
    let symbol = ctx
        .session
        .symbol_at(ctx.file, offset)
        .ok_or(RewriteDenialReason::Unsupported)?;
    let NavigationTarget::Source {
        file: declaration_file,
        range: declaration_range,
    } = symbol.target
    else {
        return Err(RewriteDenialReason::ExternalTargetReadOnly);
    };
    let old_name = ctx
        .session
        .text(ctx.file)
        .get(symbol.range.start().as_usize()..symbol.range.end().as_usize())
        .ok_or(RewriteDenialReason::Unsupported)?;
    if ctx
        .session
        .text(declaration_file)
        .get(declaration_range.start().as_usize()..declaration_range.end().as_usize())
        != Some(old_name)
    {
        return Err(RewriteDenialReason::Unsupported);
    }
    if old_name == new_name {
        return Ok(ValidatedWorkspaceEdit { files: Vec::new() });
    }
    let shape = ctx.session.decl_shape(declaration_file);
    let map = ctx.session.source_map(declaration_file);
    let mut move_to = None;
    let mut known = false;
    for (i, ty) in shape.types.iter().enumerate() {
        if map
            .type_spans
            .get(i)
            .is_some_and(|span| span.name_range == declaration_range)
        {
            known = true;
            if !valid_identifier(new_name, true) {
                return Err(RewriteDenialReason::InvalidIdentifier {
                    new_name: new_name.to_owned(),
                });
            }
            for file in ctx.session.files() {
                let other = ctx.session.decl_shape(file);
                if other.package != shape.package
                    || (ty.parent.is_some() && file != declaration_file)
                {
                    continue;
                }
                if let Some((index, _)) = other.types.iter().enumerate().find(|(_, candidate)| {
                    candidate.parent == ty.parent && candidate.name == new_name
                }) && let Some(span) = ctx.session.source_map(file).type_spans.get(index)
                {
                    return Err(conflict(
                        file,
                        span.name_range,
                        "a type with this name already exists in the same scope",
                    ));
                }
            }
            if ty.parent.is_none() && ty.modifiers.split_whitespace().any(|m| m == "public") {
                let path = ctx.session.path(declaration_file);
                let dest = path.with_file_name(format!("{new_name}.java"));
                let disk_conflict =
                    dest.exists() && !same_file::is_same_file(path, &dest).unwrap_or(false);
                let vfs_conflict = ctx
                    .session
                    .files()
                    .any(|f| f != declaration_file && ctx.session.path(f) == dest);
                if disk_conflict || vfs_conflict {
                    return Err(conflict(
                        ctx.file,
                        Utf8Range::empty(offset),
                        "the new name conflicts with an existing declaration or binding",
                    ));
                }
                move_to = Some(dest);
            }
        }
        if let Some(spans) = map.method_spans.get(i) {
            for (method, span) in ty.methods.iter().zip(spans) {
                if span.name_range == declaration_range {
                    known = true;
                    if method.constructor {
                        let type_range = map
                            .type_spans
                            .get(i)
                            .ok_or(RewriteDenialReason::Unsupported)?
                            .name_range;
                        let declaration_ctx = Context {
                            session: ctx.session,
                            file: declaration_file,
                            index: ctx.index,
                            archives: ctx.archives,
                            cache: ctx.cache,
                        };
                        return rename(&declaration_ctx, stage, type_range.start(), new_name, gaps);
                    }
                    let owner_index =
                        u32::try_from(i).map_err(|_| RewriteDenialReason::Unsupported)?;
                    let related = ctx
                        .session
                        .related_source_types(declaration_file, owner_index);
                    if !ctx.session.related_hierarchy_complete(&related) {
                        return Err(RewriteDenialReason::Unsupported);
                    }
                    if !method
                        .modifiers
                        .split_whitespace()
                        .any(|modifier| matches!(modifier, "private" | "static"))
                    {
                        let family = ctx
                            .session
                            .override_family(declaration_file, declaration_range)
                            .ok_or(RewriteDenialReason::Unsupported)?;
                        for (member_file, member_range) in family {
                            let member_shape = ctx.session.decl_shape(member_file);
                            let member_map = ctx.session.source_map(member_file);
                            for (owner, candidate_type) in member_shape.types.iter().enumerate() {
                                if member_map.method_spans.get(owner).is_some_and(|spans| {
                                    spans.iter().any(|span| span.name_range == member_range)
                                }) && candidate_type.methods.iter().any(|candidate| {
                                    candidate.name == new_name
                                        && method_signature_matches(candidate, method)
                                }) {
                                    return Err(conflict(
                                        ctx.file,
                                        Utf8Range::empty(offset),
                                        "the new name conflicts with an existing declaration or binding",
                                    ));
                                }
                            }
                        }
                    }
                    for (related_file, related_index) in related {
                        let related_shape = ctx.session.decl_shape(related_file);
                        let Some(related_ty) = related_shape.types.get(related_index as usize)
                        else {
                            return Err(RewriteDenialReason::Unsupported);
                        };
                        let Some(spans) = ctx
                            .session
                            .source_map(related_file)
                            .method_spans
                            .get(related_index as usize)
                        else {
                            continue;
                        };
                        for (candidate, span) in related_ty.methods.iter().zip(spans) {
                            if related_file == declaration_file
                                && span.name_range == declaration_range
                            {
                                continue;
                            }
                            if candidate.name == new_name
                                && method_signature_matches(candidate, method)
                            {
                                return Err(conflict(
                                    related_file,
                                    span.name_range,
                                    "the new name conflicts with an existing declaration or binding",
                                ));
                            }
                        }
                    }
                }
            }
        }
        if map
            .field_spans
            .get(i)
            .is_some_and(|spans| spans.iter().any(|s| s.name_range == declaration_range))
        {
            known = true;
            let owner_index = u32::try_from(i).map_err(|_| RewriteDenialReason::Unsupported)?;
            let related = ctx
                .session
                .related_source_types(declaration_file, owner_index);
            if !ctx.session.related_hierarchy_complete(&related) {
                return Err(RewriteDenialReason::Unsupported);
            }
            for (related_file, related_index) in related {
                let related_shape = ctx.session.decl_shape(related_file);
                let Some(related_ty) = related_shape.types.get(related_index as usize) else {
                    return Err(RewriteDenialReason::Unsupported);
                };
                let Some(spans) = ctx
                    .session
                    .source_map(related_file)
                    .field_spans
                    .get(related_index as usize)
                else {
                    continue;
                };
                for (field, span) in related_ty.fields.iter().zip(spans) {
                    if related_file == declaration_file && span.name_range == declaration_range {
                        continue;
                    }
                    if field.name == new_name {
                        return Err(conflict(
                            related_file,
                            span.name_range,
                            "a field with this name already exists",
                        ));
                    }
                }
            }
        }
    }
    if !known {
        return Err(RewriteDenialReason::Unsupported);
    }
    for file in ctx.session.files() {
        if ctx
            .index
            .and_then(|index| index.filters.get(&file))
            .is_some_and(|filter| !filter.contains(old_name))
        {
            continue;
        }
        // Unicode escapes are processed before tokenization and can hide identifiers.
        if ctx.session.text(file).contains("\\u") {
            return Err(RewriteDenialReason::Unresolved);
        }
        let parse = ctx.session.parse(file);
        if !parse.ok() {
            return Err(RewriteDenialReason::Unresolved);
        }
        for token in parse
            .syntax()
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
        {
            if token.kind() != SyntaxKind::Ident {
                continue;
            }
            if token.text() == old_name
                && ctx
                    .session
                    .symbol_at(file, token.text_range().start())
                    .is_none()
            {
                let other = Context {
                    session: ctx.session,
                    file,
                    index: ctx.index,
                    archives: ctx.archives,
                    cache: ctx.cache,
                };
                if references::local_references(&other, token.text_range().start()).is_none() {
                    return Err(RewriteDenialReason::Unresolved);
                }
            }
        }
    }
    let occurrences = references::references(ctx, offset, true);
    if occurrences.is_empty() {
        return Err(RewriteDenialReason::Unsupported);
    }
    let mut files = Vec::new();
    for file in ctx.session.files() {
        let path = ctx.session.path(file);
        if occurrences.iter().any(|target| {
            target.path == path && target.range.slice(ctx.session.text(file)) != Some(old_name)
        }) {
            return Err(RewriteDenialReason::Unsupported);
        }
        if occurrences
            .iter()
            .filter(|target| target.path == path)
            .any(|target| {
                ctx.session
                    .body_facts(file, target.range.start())
                    .is_some_and(|facts| facts.locals.iter().any(|(name, _)| name == new_name))
            })
        {
            return Err(conflict(
                ctx.file,
                Utf8Range::empty(offset),
                "the new name conflicts with an existing declaration or binding",
            ));
        }
        let edits: Vec<_> = occurrences
            .iter()
            .filter(|target| target.path == path)
            .map(|target| Edit {
                range: target.range,
                text: new_name.to_owned(),
            })
            .collect();
        if !edits.is_empty() {
            files.push(FileRenamePlan {
                file_id: file,
                expected_sha256: jux_base::Sha256Digest::hash(ctx.session.text(file).as_bytes()),
                edits,
                rename_file_to: if file == declaration_file {
                    move_to.clone()
                } else {
                    None
                },
            });
        }
    }
    files.sort_by(|a, b| ctx.session.path(a.file_id).cmp(ctx.session.path(b.file_id)));
    Ok(ValidatedWorkspaceEdit { files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jux_sema::{AnalysisHost, CompilationView};
    use std::{collections::HashMap, path::Path, sync::Arc};

    fn with_session(path: PathBuf, source: &str, check: impl FnOnce(&Context<'_>)) {
        let mut host = AnalysisHost::default();
        let module = host.add_module(CompilationView {
            complete: true,
            ..CompilationView::default()
        });
        let file = host.add_file(module, path, Arc::from(source));
        let snapshot = host.snapshot();
        let session = snapshot.session();
        let index = crate::Index::build(&session);
        let archives = HashMap::new();
        let ctx = Context {
            session: &session,
            file,
            index: Some(&index),
            archives: &archives,
            cache: Path::new("."),
        };
        check(&ctx);
    }

    fn offset_of(source: &str, needle: &str) -> Utf8Offset {
        let start = source.find(needle).expect("needle appears in source");
        Utf8Offset::try_from_usize(start).expect("offset fits")
    }

    #[test]
    fn rejects_keywords_and_malformed_names() {
        for name in [
            "", "1x", "class", "a-b", "_", "true", "null", "var", "yield", "a\0", "a\u{7f}",
            "\u{0}",
        ] {
            assert!(!valid_identifier(name, false), "{name:?}");
            assert!(!valid_identifier(name, true), "{name:?}");
        }
        for name in ["record", "sealed", "permits"] {
            assert!(valid_identifier(name, false), "{name}");
            assert!(!valid_identifier(name, true), "{name}");
        }
        for name in [
            "alpha", "$value", "_value", "π", "€", "£", "¥", "open", "module", "when",
        ] {
            assert!(valid_identifier(name, false), "{name}");
        }
        // The lexer accepts ignorable control characters, but a rename spelling must not keep them.
        assert!(jux_lexer::is_java_identifier_part('\0'));
    }

    #[test]
    fn case_only_public_class_rename_succeeds_on_existing_disk_file() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = "public class HTTPClient {}\n";
        let path = temp.path().join("HTTPClient.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path.clone(), source, |ctx| {
            let plan = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "HTTPClient"),
                "HttpClient",
                &[],
            )
            .expect("case-only rename targets the same file");
            assert_eq!(plan.files.len(), 1);
            assert_eq!(
                plan.files[0].rename_file_to,
                Some(path.with_file_name("HttpClient.java"))
            );
        });
        let other_source = "public class Other {}\n";
        let other_path = temp.path().join("Other.java");
        std::fs::write(&other_path, other_source).expect("write other source");
        with_session(path, source, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "HTTPClient"),
                "Other",
                &[],
            )
            .expect_err("a different existing file still conflicts");
            assert!(
                matches!(error, RewriteDenialReason::NameConflict { .. }),
                "{error:?}"
            );
        });
    }

    #[test]
    fn allows_contextual_keywords_on_methods_and_fields_while_blocking_restricted_type_identifiers()
    {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = concat!(
            "public class Sample {\n",
            "    int field;\n",
            "    int method() {\n",
            "        int local = field;\n",
            "        return local;\n",
            "    }\n",
            "}\n",
        );
        let path = temp.path().join("Sample.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path.clone(), source, |ctx| {
            for new_name in ["open", "to", "with", "module", "when", "record"] {
                for needle in ["method", "field", "local"] {
                    rename(
                        ctx,
                        ReadinessStage::GlobalIndexReady,
                        offset_of(source, needle),
                        new_name,
                        &[],
                    )
                    .unwrap_or_else(|error| {
                        panic!("renaming {needle} to {new_name} must succeed: {error:?}")
                    });
                }
            }
            for new_name in ["record", "sealed", "permits", "var", "class", "_", "yield"] {
                let error = rename(
                    ctx,
                    ReadinessStage::GlobalIndexReady,
                    offset_of(source, "Sample"),
                    new_name,
                    &[],
                )
                .expect_err("class cannot use a reserved or restricted type identifier");
                assert!(
                    matches!(error, RewriteDenialReason::InvalidIdentifier { .. }),
                    "{new_name}: {error:?}"
                );
            }
            for new_name in ["class", "_", "yield"] {
                let error = rename(
                    ctx,
                    ReadinessStage::GlobalIndexReady,
                    offset_of(source, "method"),
                    new_name,
                    &[],
                )
                .expect_err("method cannot use a reserved keyword");
                assert!(
                    matches!(error, RewriteDenialReason::InvalidIdentifier { .. }),
                    "{new_name}: {error:?}"
                );
            }
        });
    }

    #[test]
    fn method_rename_rejects_non_overriding_subtype_collision() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source =
            "class A { int f() { return 1; } } class B extends A { int g() { return 2; } }\n";
        let path = temp.path().join("A.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path, source, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "f()"),
                "g",
                &[],
            )
            .expect_err("subtype method with new name conflicts");
            match error {
                RewriteDenialReason::NameConflict { detail, .. } => {
                    assert!(detail.contains("conflicts"), "{detail}");
                }
                other => panic!("expected name conflict, got {other:?}"),
            }
        });
    }

    #[test]
    fn method_rename_rejects_varargs_array_collision() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = "class A { void f(int... a) {} } class B extends A { void g(int[] b) {} }\n";
        let path = temp.path().join("A.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path, source, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "f("),
                "g",
                &[],
            )
            .expect_err("varargs and array parameters collide");
            assert!(
                matches!(error, RewriteDenialReason::NameConflict { .. }),
                "{error:?}"
            );
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "g("),
                "f",
                &[],
            )
            .expect_err("reverse array and varargs parameters collide");
            assert!(
                matches!(error, RewriteDenialReason::NameConflict { .. }),
                "{error:?}"
            );
        });
    }

    #[test]
    fn varargs_normalization_matches_only_the_added_array_dimension() {
        let params = |ty: &str, varargs: bool| jux_stub::MethodDeclShape {
            params: vec![jux_stub::ParamShape {
                ty: ty.to_owned(),
                varargs,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(method_signature_matches(
            &params("int[]", true),
            &params("int[][]", false)
        ));
        assert!(!method_signature_matches(
            &params("int[]", true),
            &params("int[]", false)
        ));
    }

    #[test]
    fn field_rename_rejects_super_or_subtype_field() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = "class A { int x; } class B extends A { int y; void f() { int a = x; } }\n";
        let path = temp.path().join("A.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path.clone(), source, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "y;"),
                "x",
                &[],
            )
            .expect_err("subtype field conflicts with supertype field");
            let expected_start = Utf8Offset::try_from_usize(
                source.find("int x;").expect("field appears") + "int ".len(),
            )
            .expect("offset fits");
            let expected_range =
                Utf8Range::new(expected_start, Utf8Offset::new(expected_start.as_u32() + 1));
            assert_eq!(
                error,
                RewriteDenialReason::NameConflict {
                    file: ctx.file,
                    range: expected_range,
                    detail: "a field with this name already exists".to_owned(),
                }
            );
        });
        let reverse = "class A { int y; } class B extends A { int x; }\n";
        let reverse_path = temp.path().join("Reverse.java");
        std::fs::write(&reverse_path, reverse).expect("write source");
        with_session(reverse_path, reverse, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(reverse, "x;"),
                "y",
                &[],
            )
            .expect_err("subtype field still conflicts with supertype field");
            assert!(
                matches!(error, RewriteDenialReason::NameConflict { .. }),
                "{error:?}"
            );
        });
    }

    #[test]
    fn unrelated_type_and_different_arity_renames_still_work() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let unrelated = "class A { int f() { return 1; } } class C { int g() { return 2; } }\n";
        let unrelated_path = temp.path().join("Unrelated.java");
        std::fs::write(&unrelated_path, unrelated).expect("write source");
        with_session(unrelated_path, unrelated, |ctx| {
            let plan = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(unrelated, "f()"),
                "g",
                &[],
            )
            .expect("unrelated class method does not conflict");
            assert!(!plan.files.is_empty());
        });
        let arity = concat!(
            "class A {\n",
            "    int f() { return 1; }\n",
            "    int g(int x) { return x; }\n",
            "    int use() { return f(); }\n",
            "}\n",
        );
        let arity_path = temp.path().join("Arity.java");
        std::fs::write(&arity_path, arity).expect("write source");
        with_session(arity_path, arity, |ctx| {
            let plan = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(arity, "f()"),
                "g",
                &[],
            )
            .expect("different arity method does not conflict");
            assert_eq!(plan.files.len(), 1);
            assert_eq!(
                plan.files[0].edits.len(),
                2,
                "declaration and call are rewritten"
            );
        });
    }

    #[test]
    fn nested_subclass_referencing_outer_member_supertype() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source = concat!(
            "class Outer {\n",
            "    static class Base { int f() { return 1; } }\n",
            "    static class Sub extends Base { int g() { return 2; } }\n",
            "}\n",
        );
        let path = temp.path().join("Outer.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path, source, |ctx| {
            let plan = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "f()"),
                "h",
                &[],
            )
            .expect("resolvable nested supertype allows safe rename");
            assert!(!plan.files.is_empty());
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "f()"),
                "g",
                &[],
            )
            .expect_err("nested subclass method still conflicts");
            assert!(
                matches!(error, RewriteDenialReason::NameConflict { .. }),
                "{error:?}"
            );
        });
    }

    #[test]
    fn rename_rejects_unresolved_related_supertype() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let source =
            "class A { int f() { return 1; } } class B extends Missing { int g() { return 2; } }\n";
        let path = temp.path().join("A.java");
        std::fs::write(&path, source).expect("write source");
        with_session(path, source, |ctx| {
            let error = rename(
                ctx,
                ReadinessStage::GlobalIndexReady,
                offset_of(source, "g()"),
                "h",
                &[],
            )
            .expect_err("unresolved supertype must fail closed");
            assert_eq!(error, RewriteDenialReason::Unsupported);
        });
    }
}

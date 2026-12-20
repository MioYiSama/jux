//! Overload signatures and the current argument of an incomplete invocation.

use crate::{Context, completion};
use jux_base::Utf8Offset;
use jux_syntax::{
    SyntaxKind,
    ast::{AstNode, Expr},
};

/// A callable overload shown by signature help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Java signature including parameter names.
    pub label: String,
    /// Labels of individual formal parameters.
    pub parameters: Vec<String>,
}

/// Available overloads and the argument currently being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHelp {
    /// Candidate overloads in deterministic order.
    pub signatures: Vec<Signature>,
    /// Best overload index.
    pub active_signature: usize,
    /// Zero-based argument index.
    pub active_parameter: usize,
}

fn call_site(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut stack: Vec<(u8, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == quote {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && &bytes[i..i + 2] != b"*/" {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            b'(' | b'[' | b'{' => stack.push((bytes[i], i, 0)),
            b')' | b']' | b'}' => {
                stack.pop();
            }
            b',' => {
                if let Some((b'(', _, count)) = stack.last_mut() {
                    *count += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack
        .into_iter()
        .rev()
        .find_map(|(kind, pos, count)| (kind == b'(').then_some((pos, count)))
}

/// Returns overloads for the innermost incomplete call, if recognizable.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "overload lookup and ranking share the current invocation context"
)]
pub fn signature_help(ctx: &Context<'_>, offset: Utf8Offset) -> Option<SignatureHelp> {
    let text = ctx.session.text(ctx.file);
    let end = offset.as_usize();
    let prefix = text.get(..end)?;
    let (open, active_parameter) = call_site(prefix)?;
    let head = text[..open].trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let name = &head[name_start..];
    if name.is_empty()
        || matches!(
            name,
            "if" | "while" | "for" | "switch" | "catch" | "synchronized"
        )
    {
        return None;
    }
    let before = head[..name_start].trim_end();
    let constructor = before.split_whitespace().last() == Some("new");
    let types = if constructor {
        completion::types_for(ctx, name)
    } else if let Some(receiver) = before.strip_suffix('.') {
        let receiver = receiver.trim_end();
        let start = receiver
            .char_indices()
            .rev()
            .find(|(_, c)| !(c.is_alphanumeric() || matches!(*c, '_' | '$' | '.')))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let expr = &receiver[start..];
        let ty = completion::receiver_type(ctx, receiver.len(), expr)?;
        completion::hierarchy(ctx, &ty)
    } else {
        let map = ctx.session.source_map(ctx.file);
        let shape = ctx.session.decl_shape(ctx.file);
        let index = map
            .type_spans
            .iter()
            .enumerate()
            .rev()
            .find(|(_, span)| span.full_range.start() <= offset && offset <= span.full_range.end())
            .map(|(i, _)| i)?;
        let decl = shape.types.get(index)?;
        completion::hierarchy(ctx, &decl.name)
    };
    let facts = ctx.session.body_facts(ctx.file, offset);
    let mut argument_types = Vec::new();
    let mut selected = None;
    if let Some(facts) = &facts
        && let Some(relative_open) = open.checked_sub(facts.base.as_usize())
    {
        let arg_list = facts
            .hir
            .root
            .descendants()
            .filter(|node| {
                node.kind() == SyntaxKind::ArgList
                    && node.text_range().start().as_usize() <= relative_open
                    && relative_open < node.text_range().end().as_usize()
            })
            .min_by_key(|node| node.text_range().len());
        if let Some(list) = arg_list {
            if let Some(call) = list.parent() {
                selected = facts
                    .inference
                    .resolved_calls
                    .iter()
                    .find(|(range, _)| *range == call.text_range())
                    .map(|(_, method)| ctx.session.method_shape(*method));
            }
            for argument in list.children().filter(|node| Expr::can_cast(node.kind())) {
                let span = argument.text_range();
                if span.end().as_usize() + facts.base.as_usize() > end {
                    break;
                }
                argument_types.push(
                    facts
                        .inference
                        .expr_types
                        .iter()
                        .find(|(range, _, _)| *range == span)
                        .map(|(_, ty, _)| ty.as_str()),
                );
            }
        }
    }
    let mut methods: Vec<_> = types
        .iter()
        .flat_map(|t| &t.methods)
        .filter(|m| {
            if constructor {
                m.constructor
            } else {
                !m.constructor && m.name == name
            }
        })
        .collect();
    methods.sort_by_key(|m| completion::method_detail(m));
    methods.dedup_by(|a, b| completion::method_detail(a) == completion::method_detail(b));
    if methods.is_empty() {
        return None;
    }
    let active_signature = methods
        .iter()
        .enumerate()
        .min_by_key(|(_, method)| {
            let resolved_penalty =
                usize::from(selected.is_some_and(|resolved| resolved != **method));
            let varargs = method.params.last().is_some_and(|p| p.varargs);
            let arity_penalty = usize::from(active_parameter >= method.params.len() && !varargs);
            let mut mismatch = 0;
            let mut conversion = 0;
            for (index, ty) in argument_types.iter().enumerate() {
                let Some(ty) = ty else {
                    continue;
                };
                let param = method
                    .params
                    .get(index)
                    .or_else(|| varargs.then(|| method.params.last()).flatten());
                if let Some(param) = param {
                    let target = if param.varargs && index >= method.params.len().saturating_sub(1)
                    {
                        param.ty.trim_end_matches("[]")
                    } else {
                        &param.ty
                    };
                    mismatch += usize::from(!completion::assignable(ctx, ty, target));
                    conversion += usize::from(*ty != target);
                } else {
                    mismatch += 1;
                }
            }
            (resolved_penalty, arity_penalty, mismatch, conversion)
        })
        .map_or(0, |(index, _)| index);
    let signatures = methods
        .iter()
        .map(|method| Signature {
            label: completion::method_detail(method),
            parameters: method
                .params
                .iter()
                .map(|p| format!("{} {}", p.ty, p.name))
                .collect(),
        })
        .collect();
    Some(SignatureHelp {
        signatures,
        active_signature,
        active_parameter,
    })
}

#[cfg(test)]
mod tests {
    use super::{call_site, signature_help};
    use crate::Context;
    use jux_base::Utf8Offset;
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::Arc,
    };

    #[test]
    fn selects_overload_using_resolved_argument_type() {
        let source =
            "class Main { void f(int n) {} void f(String s) {} void run() { f(\"hi\"); } }";
        let mut host = jux_sema::AnalysisHost::default();
        let module = host.add_module(jux_sema::CompilationView::default());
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
        let end = source.find("\"hi\"").expect("argument") + 4;
        let result = signature_help(&ctx, Utf8Offset::try_from_usize(end).expect("offset"))
            .expect("signature help");
        assert!(
            result.signatures[result.active_signature]
                .label
                .contains("String s")
        );
    }

    #[test]
    fn nested_arguments_and_quoted_commas() {
        let text = "call(\"a,b\", nested(1, 2), value";
        assert_eq!(call_site(text), Some((4, 2)));
        assert_eq!(call_site("call(nested(1, "), Some((11, 1)));
    }
}

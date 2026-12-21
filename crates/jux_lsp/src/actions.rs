//! Protocol adapters for code actions and document formatting.

use std::collections::BTreeMap;

use jux_ide::{ReadinessStage, code_actions, formatting, refactor};
use serde_json::{Value, json};

fn action(req: &crate::RequestContext<'_>, action: code_actions::Action) -> crate::Result<Value> {
    let mut files: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (file, edit) in action.edits {
        let path = req.ide.session.path(file);
        if crate::protocol::is_under_external_root(path, req.ide.cache) {
            return Err(crate::failed("external source is read-only"));
        }
        if !req.versions.contains_key(path) {
            return Err(crate::failed("code action would modify an unopened file"));
        }
        let range = if file == req.ide.file {
            req.span(edit.range)
        } else {
            req.encoding.span(req.ide.session.text(file), edit.range)?
        };
        files
            .entry(path)
            .or_default()
            .push(json!({"range": range, "newText": edit.text}));
    }
    let changes: Vec<_> = files.into_iter().map(|(path, edits)| {
        Ok(json!({"textDocument": {"uri": crate::uri(path)?, "version": req.versions.get(path)}, "edits": edits}))
    }).collect::<crate::Result<_>>()?;
    Ok(
        json!({"title": action.title, "kind": action.kind, "isPreferred": action.preferred, "edit": {"documentChanges": changes}}),
    )
}

pub(crate) fn handle(req: &crate::RequestContext<'_>) -> crate::Result<Value> {
    match req.method {
        "textDocument/formatting" => Ok(Value::Array(
            formatting::format(&req.ide, req.options)
                .iter()
                .map(|edit| req.edit(edit))
                .collect(),
        )),
        "textDocument/rangeFormatting" => Ok(Value::Array(
            formatting::format_range(&req.ide, req.range()?, req.options)
                .iter()
                .map(|edit| req.edit(edit))
                .collect(),
        )),
        "textDocument/codeAction" => {
            let range = req.range()?;
            let only = req
                .params
                .pointer("/context/only")
                .and_then(Value::as_array);
            let accepts = |kind: &str| {
                only.is_none_or(|kinds| {
                    kinds.iter().filter_map(Value::as_str).any(|wanted| {
                        kind == wanted
                            || kind
                                .strip_prefix(wanted)
                                .is_some_and(|rest| rest.starts_with('.'))
                    })
                })
            };
            let diagnostics = jux_ide::diagnostics::diagnostics(&req.ide, req.stage, req.engine);
            let mut actions = Vec::new();
            if accepts("quickfix") {
                actions.extend(code_actions::quick_fixes(req.ide.file, range, &diagnostics));
            }
            if req.stage >= ReadinessStage::LocalSemanticReady {
                if accepts("source.organizeImports")
                    && let Some(organize) = code_actions::organize_imports(&req.ide, req.options)
                {
                    actions.push(organize);
                }
                if accepts("refactor.extract") {
                    actions.extend(refactor::extract_local(&req.ide, range));
                    actions.extend(refactor::extract_method(&req.ide, range));
                    actions.extend(refactor::extract_statements(&req.ide, range));
                }
            }
            Ok(Value::Array(
                actions
                    .into_iter()
                    .map(|item| action(req, item))
                    .collect::<crate::Result<_>>()?,
            ))
        }
        _ => Err(crate::invalid("unsupported action request")),
    }
}

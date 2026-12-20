//! Completion and signature-help protocol projection.

use serde_json::{Value, json};

pub(crate) fn handle(req: &crate::RequestContext<'_>) -> crate::Result<Value> {
    let offset = req.offset()?;
    if req.method == "textDocument/signatureHelp" {
        return Ok(jux_ide::signature_help::signature_help(&req.ide, offset).map_or(Value::Null, |help| {
            json!({
                "signatures": help.signatures.iter().map(|signature| json!({
                    "label": signature.label,
                    "parameters": signature.parameters.iter().map(|label| json!({"label": label})).collect::<Vec<_>>()
                })).collect::<Vec<_>>(),
                "activeSignature": help.active_signature,
                "activeParameter": help.active_parameter
            })
        }));
    }
    let (items, incomplete) = jux_ide::completion::complete(&req.ide, offset);
    let items = items
        .into_iter()
        .map(|item| {
            let mut value = json!({
                "label": item.label,
                "kind": item.kind,
                "detail": item.detail,
                "sortText": item.sort_text,
                "textEdit": req.edit(&item.edit),
                "insertTextFormat": if item.snippet { 2 } else { 1 },
            });
            if !item.additional_edits.is_empty() {
                value["additionalTextEdits"] = Value::Array(
                    item.additional_edits
                        .iter()
                        .map(|edit| req.edit(edit))
                        .collect(),
                );
            }
            if item.deprecated {
                value["tags"] = json!([1]);
            }
            value
        })
        .collect::<Vec<_>>();
    Ok(json!({"isIncomplete": incomplete, "items": items}))
}

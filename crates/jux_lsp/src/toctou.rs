//! Versioned rename edits and unopened-file digest metadata.

use serde_json::{Value, json};

use crate::{RequestContext, failed, invalid, protocol::is_under_external_root, uri};

pub(crate) fn handle(req: &RequestContext<'_>) -> crate::Result<Value> {
    let offset = req.offset()?;
    match req.method {
        "textDocument/references" => {
            if req.stage != jux_ide::ReadinessStage::GlobalIndexReady || req.ide.index.is_none() {
                return Err(failed("references require a ready global index"));
            }
            let include = req
                .params
                .pointer("/context/includeDeclaration")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let targets = jux_ide::references::references(&req.ide, offset, include);
            targets
                .iter()
                .map(|target| req.location(target))
                .collect::<crate::Result<Vec<_>>>()
                .map(Value::Array)
        }
        "textDocument/prepareRename" => Ok(jux_ide::rename::prepare_rename(&req.ide, offset)
            .map_or(Value::Null, |range| req.span(range))),
        "textDocument/rename" => {
            let name = req
                .params
                .get("newName")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("missing newName"))?;
            let plan = jux_ide::rename::rename(&req.ide, req.stage, offset, name, req.gaps)
                .map_err(|err| failed(err.to_string()))?;
            let mut changes = Vec::new();
            let mut digests = serde_json::Map::new();
            for file in plan.files {
                let path = req.ide.session.path(file.file_id);
                if is_under_external_root(path, req.ide.cache) {
                    return Err(crate::failed("external source is read-only"));
                }
                let file_uri = uri(path)?;
                let version = req.versions.get(path).copied();
                if version.is_none() {
                    if !req.annotations {
                        return Err(failed(
                            "rename touches an unopened file but the client does not support change annotations",
                        ));
                    }
                    let digest = file.expected_sha256.to_hex();
                    digests.insert(file_uri.clone(), Value::String(digest));
                }
                let lines = jux_base::LineIndex::try_new(req.ide.session.text(file.file_id))
                    .map_err(|_| failed("source text exceeds maximum indexed size"))?;
                let edits: Vec<Value> = file.edits.iter().map(|edit| {
                    let mut value = json!({"range": req.encoding.indexed_span(&lines, edit.range), "newText": edit.text});
                    if version.is_none() { value["annotationId"] = json!("unopened-disk-file"); }
                    value
                }).collect();
                changes.push(
                    json!({"textDocument": {"uri": file_uri, "version": version}, "edits": edits}),
                );
                if let Some(destination) = file.rename_file_to {
                    let mut operation =
                        json!({"kind": "rename", "oldUri": file_uri, "newUri": uri(&destination)?});
                    if version.is_none() {
                        operation["annotationId"] = json!("unopened-disk-file");
                    }
                    changes.push(operation);
                }
            }
            let mut result =
                json!({"documentChanges": changes, "experimental": {"expectedDigests": digests}});
            if !digests.is_empty() {
                result["changeAnnotations"] = json!({"unopened-disk-file": {"label": "Modify unopened disk file", "needsConfirmation": true, "description": "Verify the file digest immediately before applying this edit."}});
            }
            Ok(result)
        }
        _ => Err(invalid("unsupported rename request")),
    }
}

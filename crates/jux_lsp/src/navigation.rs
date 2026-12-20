//! LSP adapters for hover and navigation.

use crate::{RequestContext, Result};
use serde_json::{Value, json};

pub(crate) fn handle(req: &RequestContext<'_>) -> Result<Value> {
    let offset = req.offset()?;
    if req.method == "textDocument/hover" {
        return Ok(jux_ide::hover::hover(&req.ide, offset).map_or(Value::Null, |hover| json!({"contents": {"kind": "markdown", "value": hover.markdown}, "range": req.span(hover.range)})));
    }
    let targets = match req.method {
        "textDocument/definition" => jux_ide::goto::goto_definition(&req.ide, offset),
        "textDocument/typeDefinition" => jux_ide::goto::goto_type_definition(&req.ide, offset),
        "textDocument/implementation" => jux_ide::goto::goto_implementation(&req.ide, offset),
        _ => return Err(crate::invalid("unsupported navigation method")),
    };
    targets
        .iter()
        .map(|target| req.location(target))
        .collect::<Result<Vec<_>>>()
        .map(Value::Array)
}

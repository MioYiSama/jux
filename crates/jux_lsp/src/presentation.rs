//! Protocol conversion for outlines, semantic tokens and inlay hints.

use crate::{RequestContext, Result};
use jux_ide::{inlay_hints, semantic_tokens, symbols};
use serde_json::{Value, json};

pub(crate) fn legend() -> Value {
    json!({"tokenTypes": semantic_tokens::TOKEN_TYPES, "tokenModifiers": semantic_tokens::TOKEN_MODIFIERS})
}

fn document_symbol(req: &RequestContext<'_>, symbol: &symbols::DocumentSymbol) -> Value {
    json!({"name":symbol.name,"kind":symbol.kind,"range":req.span(symbol.range),"selectionRange":req.span(symbol.selection),"children":symbol.children.iter().map(|child| document_symbol(req, child)).collect::<Vec<_>>()})
}

pub(crate) fn handle(req: &RequestContext<'_>) -> Result<Value> {
    match req.method {
        "textDocument/documentSymbol" => Ok(Value::Array(
            symbols::document_symbols(&req.ide)
                .iter()
                .map(|symbol| document_symbol(req, symbol))
                .collect(),
        )),
        "workspace/symbol" => {
            let query = req
                .params
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("");
            symbols::workspace_symbols(&req.ide, query).into_iter().map(|symbol| Ok(json!({"name":symbol.name,"kind":symbol.kind,"containerName":symbol.container,"location":req.location(&symbol.target)?}))).collect::<Result<Vec<_>>>().map(Value::Array)
        }
        "textDocument/inlayHint" => {
            let hints = inlay_hints::inlay_hints(&req.ide, req.range()?);
            Ok(Value::Array(hints.into_iter().map(|hint| json!({"position":req.position(hint.position),"label":hint.label,"kind":hint.kind})).collect()))
        }
        "textDocument/semanticTokens/full" | "textDocument/semanticTokens/range" => {
            let range = if req.method.ends_with("/range") {
                Some(req.range()?)
            } else {
                None
            };
            let tokens = semantic_tokens::semantic_tokens(&req.ide, range);
            let mut data = Vec::with_capacity(tokens.len() * 5);
            let (mut previous_line, mut previous_character) = (0u64, 0u64);
            for token in tokens {
                let start = req.position(token.range.start());
                let end = req.position(token.range.end());
                let (Some(line), Some(character), Some(end_line), Some(end_character)) = (
                    start["line"].as_u64(),
                    start["character"].as_u64(),
                    end["line"].as_u64(),
                    end["character"].as_u64(),
                ) else {
                    continue;
                };
                if line != end_line || end_character <= character {
                    continue;
                }
                let delta_line = line - previous_line;
                let delta_start = if delta_line == 0 {
                    character - previous_character
                } else {
                    character
                };
                data.extend([
                    delta_line,
                    delta_start,
                    end_character - character,
                    u64::from(token.token_type),
                    u64::from(token.modifiers),
                ]);
                previous_line = line;
                previous_character = character;
            }
            Ok(json!({"data":data}))
        }
        _ => Err(crate::invalid("unsupported presentation method")),
    }
}

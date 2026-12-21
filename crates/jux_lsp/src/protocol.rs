//! Translation between JSON-RPC and protocol-independent editor operations.
use crate::position::Encoding;
use jux_base::{LineIndex, Utf8Offset, Utf8Range};
use jux_ide::{Context, Edit, ReadinessStage, Target};
use lsp_server::{ErrorCode, ResponseError};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use url::Url;

pub(crate) type Result<T> = std::result::Result<T, ResponseError>;
pub(crate) fn error(code: ErrorCode, message: impl Into<String>) -> ResponseError {
    ResponseError {
        code: code as i32,
        message: message.into(),
        data: None,
    }
}
pub(crate) fn invalid(message: impl Into<String>) -> ResponseError {
    error(ErrorCode::InvalidParams, message)
}
pub(crate) fn failed(message: impl Into<String>) -> ResponseError {
    error(ErrorCode::RequestFailed, message)
}
pub(crate) fn uri(path: &Path) -> Result<String> {
    Url::from_file_path(dunce::simplified(path))
        .map(Into::into)
        .map_err(|()| invalid("expected an absolute file path"))
}
pub(crate) fn path(uri: &str) -> Result<PathBuf> {
    let url = Url::parse(uri).map_err(|e| invalid(e.to_string()))?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("expected a file URI"));
    }
    let file = url
        .to_file_path()
        .map_err(|()| invalid("invalid file URI"))?;
    Ok(normalize(&file))
}
pub(crate) fn normalize(file: &Path) -> PathBuf {
    if let Ok(p) = dunce::canonicalize(file) {
        return p;
    }
    if let (Some(parent), Some(name)) = (file.parent(), file.file_name())
        && let Ok(p) = dunce::canonicalize(parent)
    {
        return p.join(name);
    }
    file.to_path_buf()
}
pub(crate) fn is_under_external_root(path: &Path, cache: &Path) -> bool {
    let external = normalize(&cache.join("lsp-sources"));
    normalize(path).starts_with(external)
}

pub(crate) struct RequestContext<'a> {
    pub(crate) ide: Context<'a>,
    pub(crate) method: &'a str,
    pub(crate) params: &'a Value,
    pub(crate) stage: ReadinessStage,
    pub(crate) engine: &'a jux_lint::LintEngine,
    pub(crate) options: &'a jux_fmt::FormatOptions,
    pub(crate) versions: &'a HashMap<PathBuf, i32>,
    pub(crate) gaps: &'a [String],
    pub(crate) annotations: bool,
    pub(crate) encoding: Encoding,
    pub(crate) lines: &'a LineIndex,
}
impl RequestContext<'_> {
    pub(crate) fn offset(&self) -> Result<Utf8Offset> {
        self.encoding.offset(self.lines, &self.params["position"])
    }
    pub(crate) fn range(&self) -> Result<Utf8Range> {
        self.encoding.range(self.lines, &self.params["range"])
    }
    pub(crate) fn position(&self, offset: Utf8Offset) -> Value {
        self.encoding.position(self.lines, offset)
    }
    pub(crate) fn span(&self, range: Utf8Range) -> Value {
        self.encoding.indexed_span(self.lines, range)
    }
    pub(crate) fn edit(&self, edit: &Edit) -> Value {
        json!({"range":self.span(edit.range),"newText":edit.text})
    }
    pub(crate) fn location(&self, target: &Target) -> Result<Value> {
        let session = self.ide.session;
        let range = if target.path == session.path(self.ide.file) {
            self.span(target.range)
        } else if let Some(file) = session.files().find(|&id| session.path(id) == target.path) {
            let lines = LineIndex::try_new(session.text(file))
                .map_err(|_| failed("source text exceeds maximum indexed size"))?;
            self.encoding.indexed_span(&lines, target.range)
        } else {
            let text = std::fs::read_to_string(&target.path).map_err(|e| failed(e.to_string()))?;
            let lines = LineIndex::try_new(&text)
                .map_err(|_| failed("source text exceeds maximum indexed size"))?;
            self.encoding.indexed_span(&lines, target.range)
        };
        Ok(json!({"uri":uri(&target.path)?,"range":range}))
    }
    pub(crate) fn dispatch(&self) -> Result<Value> {
        match self.method {
            "textDocument/completion" | "textDocument/signatureHelp" => {
                crate::completion::handle(self)
            }
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/typeDefinition"
            | "textDocument/implementation" => crate::navigation::handle(self),
            "textDocument/prepareRename" | "textDocument/rename" | "textDocument/references" => {
                crate::toctou::handle(self)
            }
            "textDocument/codeAction"
            | "textDocument/formatting"
            | "textDocument/rangeFormatting" => crate::actions::handle(self),
            "textDocument/semanticTokens/full"
            | "textDocument/semanticTokens/range"
            | "textDocument/inlayHint"
            | "textDocument/documentSymbol"
            | "workspace/symbol" => crate::presentation::handle(self),
            _ => Err(error(ErrorCode::MethodNotFound, self.method)),
        }
    }
}
pub(crate) fn diagnostics(
    ide: &Context<'_>,
    stage: ReadinessStage,
    engine: &jux_lint::LintEngine,
    encoding: Encoding,
    lines: &LineIndex,
) -> Value {
    use jux_diagnostics::Severity;
    let items=jux_ide::diagnostics::diagnostics(ide,stage,engine).into_iter().map(|d| {
            let severity=match d.severity {Severity::Error=>1,Severity::Warning=>2,Severity::Hint=>4,_=>3};
            json!({"range":encoding.indexed_span(lines,d.primary_span.range),"severity":severity,"code":d.code.as_str(),"source":"jux","message":d.message})
        }).collect();
    Value::Array(items)
}

pub(crate) fn capabilities(encoding: Encoding) -> Value {
    json!({"capabilities":{
        "positionEncoding":encoding.name(),"textDocumentSync":{"openClose":true,"change":2,"save":true},
        "completionProvider":{"triggerCharacters":[".","@"]},"signatureHelpProvider":{"triggerCharacters":["(",","]},
        "hoverProvider":true,"definitionProvider":true,"typeDefinitionProvider":true,"implementationProvider":true,
        "referencesProvider":true,"renameProvider":{"prepareProvider":true},"documentSymbolProvider":true,"workspaceSymbolProvider":true,
        "semanticTokensProvider":{"legend":crate::presentation::legend(),"full":true,"range":true},"inlayHintProvider":true,
        "codeActionProvider":{"codeActionKinds":["quickfix","source.organizeImports","refactor.extract"]},
        "documentFormattingProvider":true,"documentRangeFormattingProvider":true,
        "executeCommandProvider":{"commands":["jux.syncProject","jux.verifyUnopenedDigests","jux.verifyAndApplyRename"]}
    },"serverInfo":{"name":"jux","version":env!("CARGO_PKG_VERSION")}})
}

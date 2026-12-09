//! Spike A: Salsa `DeclShape` vs `DeclSourceMap` separation, early cutoff, and
//! snapshot consistency prototype.
//!
//! Uses a minimal Java method-declaration scanner (no full parser required) to
//! verify Contract 3:
//!
//! 1. `FileDeclShape` carries **zero** source offsets or ranges and derives
//!    standard `PartialEq`/`Eq`/`Hash`.
//! 2. `DeclSourceMap` maps `DeclIdx -> Utf8Range` in a separate tracked query
//!    that semantic queries (`infer_body`) never depend on.
//! 3. Presentation-layer lookups (`goto_definition`) always resolve `DeclIdx`
//!    against the `DeclSourceMap` of the **same** Salsa snapshot (or observe
//!    cancellation), never pairing an old `DeclIdx` with a newer `DeclSourceMap`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jux_base::{FileId, Idx, LineCol, LineIndex, Utf8Offset, Utf8Range};

/// Marker type for method declarations within a single Java source file.
#[derive(Debug)]
pub struct MethodDeclTag;

/// Stable file-local ordinal identifying a method declaration.
pub type DeclIdx = Idx<MethodDeclTag>;

/// Position-free semantic shape of a single Java method declaration.
///
/// Intentionally contains **no** [`Utf8Offset`], [`Utf8Range`], or [`LineCol`]
/// fields so body-only edits trigger Salsa early cutoff.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MethodShape {
    /// File-local declaration ordinal.
    pub idx: DeclIdx,
    /// Method identifier.
    pub name: String,
    /// Declared return type text.
    pub return_type: String,
    /// Ordered parameter type names.
    pub param_types: Vec<String>,
}

/// Position-free declaration shape of a Java source file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileDeclShape {
    /// Declared class name.
    pub class_name: String,
    /// Top-level methods in declaration order.
    pub methods: Vec<MethodShape>,
}

/// Presentation-layer mapping from [`DeclIdx`] to exact source positions.
///
/// Semantic queries such as [`infer_body`] must never depend on this query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclSourceMap {
    /// Exact [`Utf8Range`] of each method's identifier token, indexed by `DeclIdx`.
    pub method_name_spans: Vec<Utf8Range>,
    /// Line index for converting `Utf8Range` to `LineCol` at the UI boundary.
    pub line_index: LineIndex,
}

impl DeclSourceMap {
    /// Looks up the name span of `idx` in this snapshot's source map.
    pub fn name_span(&self, idx: DeclIdx) -> Option<Utf8Range> {
        self.method_name_spans.get(idx.as_usize()).copied()
    }

    /// Looks up the 0-based [`LineCol`] of `idx`'s method identifier.
    pub fn name_line_col(&self, idx: DeclIdx) -> Option<LineCol> {
        let range = self.name_span(idx)?;
        self.line_index.line_col(range.start())
    }
}

/// Intentionally **broken** method shape that leaks `Utf8Range` into the
/// semantic shape, used exclusively by the anti-vacuous self-check red test.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrokenMethodShapeWithSpan {
    /// File-local declaration ordinal.
    pub idx: DeclIdx,
    /// Method identifier.
    pub name: String,
    /// Declared return type text.
    pub return_type: String,
    /// Ordered parameter type names.
    pub param_types: Vec<String>,
    /// Deliberate contract violation: source span embedded in semantic shape.
    pub leaked_name_span: Utf8Range,
}

/// Intentionally **broken** file shape containing spans for the self-check red test.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrokenFileDeclShape {
    /// Declared class name.
    pub class_name: String,
    /// Methods with embedded byte spans.
    pub methods: Vec<BrokenMethodShapeWithSpan>,
}

/// Result of cross-file body type inference on File B.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferResult {
    /// Resolved target call, if File B calls a matching method on File A.
    pub resolved_call: Option<ResolvedCall>,
}

/// A cross-file method call resolved by [`infer_body`].
///
/// Notice that this stores only `(FileId, DeclIdx)` and semantic type info —
/// never any byte offset or line number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCall {
    /// File containing the callee declaration.
    pub target_file: FileId,
    /// Local declaration ordinal of the callee in `target_file`.
    pub target_decl: DeclIdx,
    /// Inferred return type of the call expression.
    pub return_type: String,
}

/// Resolved presentation-layer jump target returned by [`goto_definition`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionLocation {
    /// Target file identifier.
    pub file_id: FileId,
    /// Exact UTF-8 byte range of the target method's identifier.
    pub name_span: Utf8Range,
    /// 0-based line/column of the target method's identifier.
    pub line_col: LineCol,
    /// The actual identifier text sliced from the snapshot's source text.
    pub target_name: String,
}

/// Salsa database trait for Spike A.
#[salsa::db]
pub trait Db: salsa::Database {
    /// Records one real execution (cache miss) of the separated [`infer_body`] query.
    fn record_infer_body_run(&self);

    /// Records one real execution (cache miss) of the intentionally broken
    /// coupled [`broken_infer_body_coupled`] query.
    fn record_broken_infer_body_run(&self);
}

/// Concrete Salsa database for Spike A with execution counters.
#[salsa::db]
#[derive(Clone, Default)]
pub struct SpikeADb {
    storage: salsa::Storage<Self>,
    infer_body_runs: Arc<AtomicUsize>,
    broken_infer_body_runs: Arc<AtomicUsize>,
}

impl SpikeADb {
    /// Creates a new empty Spike A database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns how many times [`infer_body`] actually executed (not memoized).
    pub fn infer_body_runs(&self) -> usize {
        self.infer_body_runs.load(Ordering::SeqCst)
    }

    /// Returns how many times [`broken_infer_body_coupled`] actually executed.
    pub fn broken_infer_body_runs(&self) -> usize {
        self.broken_infer_body_runs.load(Ordering::SeqCst)
    }
}

#[salsa::db]
impl salsa::Database for SpikeADb {}

#[salsa::db]
impl Db for SpikeADb {
    fn record_infer_body_run(&self) {
        self.infer_body_runs.fetch_add(1, Ordering::SeqCst);
    }

    fn record_broken_infer_body_run(&self) {
        self.broken_infer_body_runs.fetch_add(1, Ordering::SeqCst);
    }
}

#[allow(missing_docs)] // Salsa's #[salsa::input] macro generates undocumented builder/setter methods
mod inputs {
    use jux_base::FileId;

    /// Input representing one Java source file in the Spike A database.
    #[salsa::input]
    pub struct SourceFile {
        /// Stable file identifier.
        #[returns(copy)]
        pub file_id: FileId,
        /// Current UTF-8 source text.
        #[returns(ref)]
        pub text: String,
    }

    /// Pair of files (`file_a` declaring methods, `file_b` calling a method in `file_a`).
    #[salsa::input]
    pub struct WorkspaceFiles {
        /// Callee file declaring methods.
        #[returns(copy)]
        pub file_a: SourceFile,
        /// Caller file invoking a method from `file_a`.
        #[returns(copy)]
        pub file_b: SourceFile,
    }
}

pub use inputs::{SourceFile, WorkspaceFiles};

/// Extracts the position-free [`FileDeclShape`] of `file`.
///
/// Salsa compares the returned value with derived `Eq`; body-only edits leave
/// this output identical and trigger early cutoff for all downstream queries.
#[salsa::tracked]
pub fn file_decl_shape(db: &dyn Db, file: SourceFile) -> FileDeclShape {
    let parsed = parse_minimal_java(file.text(db));
    FileDeclShape {
        class_name: parsed.class_name,
        methods: parsed
            .methods
            .into_iter()
            .enumerate()
            .map(|(i, m)| MethodShape {
                idx: DeclIdx::try_from_usize(i).expect("method count fits in u32"),
                name: m.name,
                return_type: m.return_type,
                param_types: m.param_types,
            })
            .collect(),
    }
}

/// Extracts the [`DeclSourceMap`] of `file` for presentation-layer queries only.
#[salsa::tracked]
pub fn file_source_map(db: &dyn Db, file: SourceFile) -> DeclSourceMap {
    let text = file.text(db);
    let parsed = parse_minimal_java(text);
    DeclSourceMap {
        method_name_spans: parsed.methods.into_iter().map(|m| m.name_span).collect(),
        line_index: LineIndex::new(text),
    }
}

/// Infers the cross-file method call inside `file_b` by reading ONLY
/// `file_decl_shape(file_a)` (never `file_source_map`).
#[salsa::tracked]
pub fn infer_body(db: &dyn Db, ws: WorkspaceFiles) -> InferResult {
    db.record_infer_body_run();

    let file_a = ws.file_a(db);
    let file_b = ws.file_b(db);
    let shape_a = file_decl_shape(db, file_a);

    let Some(call) = find_first_qualified_call(file_b.text(db)) else {
        return InferResult {
            resolved_call: None,
        };
    };

    if call.target_class != shape_a.class_name {
        return InferResult {
            resolved_call: None,
        };
    }

    let resolved_call = shape_a
        .methods
        .iter()
        .find(|m| m.name == call.method_name && m.param_types.len() == call.arg_count)
        .map(|m| ResolvedCall {
            target_file: file_a.file_id(db),
            target_decl: m.idx,
            return_type: m.return_type.clone(),
        });

    InferResult { resolved_call }
}

/// Intentionally broken query embedding spans in the shape (for self-check red test).
#[salsa::tracked]
pub fn broken_file_decl_shape_with_spans(db: &dyn Db, file: SourceFile) -> BrokenFileDeclShape {
    let parsed = parse_minimal_java(file.text(db));
    BrokenFileDeclShape {
        class_name: parsed.class_name,
        methods: parsed
            .methods
            .into_iter()
            .enumerate()
            .map(|(i, m)| BrokenMethodShapeWithSpan {
                idx: DeclIdx::try_from_usize(i).expect("method count fits in u32"),
                name: m.name,
                return_type: m.return_type,
                param_types: m.param_types,
                leaked_name_span: m.name_span,
            })
            .collect(),
    }
}

/// Intentionally broken `infer_body` depending on [`broken_file_decl_shape_with_spans`].
#[salsa::tracked]
pub fn broken_infer_body_coupled(db: &dyn Db, ws: WorkspaceFiles) -> InferResult {
    db.record_broken_infer_body_run();

    let file_a = ws.file_a(db);
    let file_b = ws.file_b(db);
    let shape_a = broken_file_decl_shape_with_spans(db, file_a);

    let Some(call) = find_first_qualified_call(file_b.text(db)) else {
        return InferResult {
            resolved_call: None,
        };
    };

    if call.target_class != shape_a.class_name {
        return InferResult {
            resolved_call: None,
        };
    }

    let resolved_call = shape_a
        .methods
        .iter()
        .find(|m| m.name == call.method_name && m.param_types.len() == call.arg_count)
        .map(|m| ResolvedCall {
            target_file: file_a.file_id(db),
            target_decl: m.idx,
            return_type: m.return_type.clone(),
        });

    InferResult { resolved_call }
}

/// Presentation-layer "Go to Definition" that resolves `infer_body` and maps
/// the resulting [`DeclIdx`] through the **same** snapshot's [`DeclSourceMap`].
pub fn goto_definition(db: &dyn Db, ws: WorkspaceFiles) -> Option<DefinitionLocation> {
    let inferred = infer_body(db, ws);
    let call = inferred.resolved_call.as_ref()?;
    resolve_decl_location(db, ws.file_a(db), call.target_decl)
}

/// Maps a [`DeclIdx`] to its [`DefinitionLocation`] within the given snapshot.
pub fn resolve_decl_location(
    db: &dyn Db,
    file: SourceFile,
    decl_idx: DeclIdx,
) -> Option<DefinitionLocation> {
    let source_map = file_source_map(db, file);
    let name_span = source_map.name_span(decl_idx)?;
    let line_col = source_map.line_index.line_col(name_span.start())?;
    let target_name = name_span.slice(file.text(db))?.to_owned();
    Some(DefinitionLocation {
        file_id: file.file_id(db),
        name_span,
        line_col,
        target_name,
    })
}

// ---------------------------------------------------------------------------
// Minimal Java method scanner (intentionally narrow, zero full-parser scope)
// ---------------------------------------------------------------------------

struct ParsedFile {
    class_name: String,
    methods: Vec<ParsedMethod>,
}

struct ParsedMethod {
    name: String,
    name_span: Utf8Range,
    return_type: String,
    param_types: Vec<String>,
}

struct CallSite {
    target_class: String,
    method_name: String,
    arg_count: usize,
}

fn parse_minimal_java(src: &str) -> ParsedFile {
    let bytes = src.as_bytes();
    let mut cursor = 0;

    // Locate `class <ClassName> {`.
    let mut class_name = String::new();
    while let Some((tok, start, end)) = next_token(src, &mut cursor) {
        if tok == "class" {
            if let Some((name, _, _)) = next_token(src, &mut cursor) {
                name.clone_into(&mut class_name);
            }
            // Advance to opening `{` of class body.
            while let Some((t, _, _)) = next_token(src, &mut cursor) {
                if t == "{" {
                    break;
                }
            }
            break;
        }
        let _ = (start, end);
    }

    let mut methods = Vec::new();
    let mut header_tokens: Vec<(&str, usize, usize)> = Vec::new();

    while let Some((tok, start, end)) = next_token(src, &mut cursor) {
        match tok {
            "}" => break,
            ";" => {
                // Field or empty statement; discard accumulated header tokens.
                header_tokens.clear();
            }
            "(" => {
                let param_start = end;
                let Some(param_end) = scan_matching_delim(bytes, &mut cursor, b'(', b')') else {
                    break;
                };
                // Skip optional `throws ...` until `{` or `;`.
                let mut has_body = false;
                while let Some((after_tok, _, _)) = next_token(src, &mut cursor) {
                    if after_tok == "{" {
                        has_body = true;
                        break;
                    }
                    if after_tok == ";" {
                        break;
                    }
                }
                if has_body {
                    let _ = scan_matching_delim(bytes, &mut cursor, b'{', b'}');
                }
                if let Some((name_tok, name_start, name_end)) = header_tokens.pop()
                    && let Some((ret_tok, _, _)) = header_tokens.pop()
                {
                    let params_str = &src[param_start..param_end];
                    let param_types = parse_param_types(params_str);
                    let name_span = Utf8Range::new(
                        Utf8Offset::try_from_usize(name_start).expect("offset fits"),
                        Utf8Offset::try_from_usize(name_end).expect("offset fits"),
                    );
                    methods.push(ParsedMethod {
                        name: name_tok.to_owned(),
                        name_span,
                        return_type: ret_tok.to_owned(),
                        param_types,
                    });
                }
                header_tokens.clear();
            }
            "{" => {
                // Static/instance initializer block; skip body.
                let _ = scan_matching_delim(bytes, &mut cursor, b'{', b'}');
                header_tokens.clear();
            }
            _ => {
                header_tokens.push((tok, start, end));
            }
        }
    }

    ParsedFile {
        class_name,
        methods,
    }
}

fn parse_param_types(params_str: &str) -> Vec<String> {
    let trimmed = params_str.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(',')
        .filter_map(|param| {
            let mut parts = param.split_whitespace();
            let first = parts.next()?;
            // Skip `final` modifier if present.
            if first == "final" {
                parts.next().map(str::to_owned)
            } else {
                Some(first.to_owned())
            }
        })
        .collect()
}

fn find_first_qualified_call(src: &str) -> Option<CallSite> {
    let bytes = src.as_bytes();
    let mut cursor = 0;

    // Collect tokens inside method bodies looking for `<Ident> . <Ident> ( <args> )`.
    let mut prev2: Option<&str> = None;
    let mut prev1: Option<&str> = None;

    while let Some((tok, _start, end)) = next_token(src, &mut cursor) {
        if tok == "("
            && let (Some(class_tok), Some(dot_tok)) = (prev2, prev1)
        {
            let _ = (class_tok, dot_tok);
        }
        if tok == "."
            && let Some(target_class) = prev1
            && is_ident(target_class)
            && let Some((method_name, _, _)) = next_token(src, &mut cursor)
            && is_ident(method_name)
            && let Some((open, _, open_end)) = next_token(src, &mut cursor)
            && open == "("
        {
            let close_pos = scan_matching_delim(bytes, &mut cursor, b'(', b')')?;
            let args_str = src[open_end..close_pos].trim();
            let arg_count = if args_str.is_empty() {
                0
            } else {
                args_str.split(',').count()
            };
            return Some(CallSite {
                target_class: target_class.to_owned(),
                method_name: method_name.to_owned(),
                arg_count,
            });
        }
        prev2 = prev1;
        prev1 = Some(tok);
        let _ = end;
    }

    None
}

fn next_token<'a>(src: &'a str, cursor: &mut usize) -> Option<(&'a str, usize, usize)> {
    let bytes = src.as_bytes();
    let len = bytes.len();

    while *cursor < len {
        let b = bytes[*cursor];
        if b.is_ascii_whitespace() {
            *cursor += 1;
            continue;
        }
        // Line comment `// ...`
        if b == b'/' && *cursor + 1 < len && bytes[*cursor + 1] == b'/' {
            *cursor += 2;
            while *cursor < len && bytes[*cursor] != b'\n' {
                *cursor += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && *cursor + 1 < len && bytes[*cursor + 1] == b'*' {
            *cursor += 2;
            while *cursor + 1 < len && !(bytes[*cursor] == b'*' && bytes[*cursor + 1] == b'/') {
                *cursor += 1;
            }
            *cursor = (*cursor + 2).min(len);
            continue;
        }
        // String literal
        if b == b'"' {
            let start = *cursor;
            *cursor += 1;
            while *cursor < len {
                if bytes[*cursor] == b'\\' {
                    *cursor = (*cursor + 2).min(len);
                    continue;
                }
                if bytes[*cursor] == b'"' {
                    *cursor += 1;
                    break;
                }
                *cursor += 1;
            }
            return Some((&src[start..*cursor], start, *cursor));
        }
        // Identifier or keyword
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = *cursor;
            *cursor += 1;
            while *cursor < len
                && (bytes[*cursor].is_ascii_alphanumeric()
                    || bytes[*cursor] == b'_'
                    || bytes[*cursor] == b'$')
            {
                *cursor += 1;
            }
            return Some((&src[start..*cursor], start, *cursor));
        }
        // Single punctuation byte (handles UTF-8 safely via char len if non-ASCII)
        let start = *cursor;
        let ch = src[start..].chars().next()?;
        *cursor += ch.len_utf8();
        return Some((&src[start..*cursor], start, *cursor));
    }

    None
}

fn scan_matching_delim(bytes: &[u8], cursor: &mut usize, open: u8, close: u8) -> Option<usize> {
    let mut depth: usize = 1;
    let len = bytes.len();
    while *cursor < len {
        let b = bytes[*cursor];
        if b == b'/' && *cursor + 1 < len && bytes[*cursor + 1] == b'/' {
            *cursor += 2;
            while *cursor < len && bytes[*cursor] != b'\n' {
                *cursor += 1;
            }
            continue;
        }
        if b == b'/' && *cursor + 1 < len && bytes[*cursor + 1] == b'*' {
            *cursor += 2;
            while *cursor + 1 < len && !(bytes[*cursor] == b'*' && bytes[*cursor + 1] == b'/') {
                *cursor += 1;
            }
            *cursor = (*cursor + 2).min(len);
            continue;
        }
        if b == b'"' {
            *cursor += 1;
            while *cursor < len {
                if bytes[*cursor] == b'\\' {
                    *cursor = (*cursor + 2).min(len);
                    continue;
                }
                if bytes[*cursor] == b'"' {
                    *cursor += 1;
                    break;
                }
                *cursor += 1;
            }
            continue;
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                let close_pos = *cursor;
                *cursor += 1;
                return Some(close_pos);
            }
        }
        *cursor += 1;
    }
    None
}

fn is_ident(tok: &str) -> bool {
    tok.bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'$')
}

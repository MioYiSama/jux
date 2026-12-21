//! Shared, read-only Java analysis for batch tooling and editor requests.

mod checks;
mod cursor;
mod hierarchy;
mod host;
pub mod locals;
mod navigation;
pub mod usage;

use std::sync::OnceLock;

use jux_base::{FileId, Utf8Offset, Utf8Range};
use jux_db::{RootDatabase, file_source_map};
use jux_diagnostics::{CodeFix, Diagnostic, FileSpan, FileTextEdit};
use jux_hir::{BodyId, ImportFact};
use jux_syntax::Parse;

pub use cursor::{BinaryClassLocation, BodyCursorContext, SymbolResolution};
pub use host::{AnalysisHost, AnalysisSnapshot};
pub use jux_db::{CompilationView, CompilationViewInput, QueryEventKind, SourceVisibility};
pub use jux_types::Nullness;
pub use navigation::{NavigationTarget, ResolvedMethod, ResolvedSymbol, TypeDisplay};

/// An independent query stack tied to an immutable snapshot.
pub struct AnalysisSession<'db> {
    db: RootDatabase,
    sources: &'db host::SourceRegistry,
    method_uses: &'db OnceLock<usage::MethodUses>,
}

/// Results shared between the compiler checks, lint rules and fix engine.
pub struct FileSemanticReport {
    /// Identity used by all diagnostics and edits.
    pub file_id: FileId,
    /// Full CST assembled from cached body trees.
    pub parse: Parse,
    /// Syntax, type and semantic rule findings prior to lint configuration.
    pub diagnostics: Vec<Diagnostic>,
    /// Import proofs in source order.
    pub imports: Vec<ImportFact>,
    /// Class ranges with a matching declared, generated or inherited pair.
    pub equals_hashcode_satisfied: Vec<Utf8Range>,
}

fn absolute(range: Utf8Range, base: Utf8Offset) -> Utf8Range {
    Utf8Range::new(
        base.checked_add(range.start())
            .expect("body starts in file"),
        base.checked_add(range.end()).expect("body ends in file"),
    )
}

impl AnalysisSession<'_> {
    /// Resolves a source class and returns its effective declared and synthesized members.
    pub fn class(&self, file: FileId, name: &str) -> Option<&jux_augment::AugmentedClass> {
        let class = jux_hir::resolve_class(&self.db, *self.sources.get(&file)?, name)?;
        Some(jux_augment::augmented_class(&self.db, class))
    }

    /// Returns source text from this exact revision.
    ///
    /// # Panics
    /// The file must belong to this snapshot.
    pub fn text(&self, file: FileId) -> &str {
        self.sources[&file].text(&self.db)
    }

    /// Checks the compilation unit and projects body-local diagnostics into the file.
    ///
    /// # Panics
    /// The file must belong to this snapshot.
    pub fn check_file(&self, file_id: FileId) -> FileSemanticReport {
        let _span = jux_base::trace::span_with_arg("salsa_query", "check_file", || {
            format!("file={}", file_id.as_u32())
        });
        let db = &self.db;
        let file = self.sources[&file_id];
        let parse = jux_hir::expanded_file(db, file).clone();
        let root = parse.syntax();
        let mut diagnostics: Vec<_> = parse
            .errors()
            .iter()
            .map(|e| e.to_diagnostic(file_id))
            .collect();
        diagnostics.extend(jux_hir::declaration_diagnostics(db, file));
        let equals_hashcode_satisfied = checks::declarations(db, file, &root, &mut diagnostics);
        let map = file_source_map(db, file);
        let anchors = if checks::processing_only(db, file) {
            &[][..]
        } else {
            map.body_anchors.as_slice()
        };
        for (i, anchor) in anchors.iter().enumerate() {
            let body = BodyId::new(
                db,
                file,
                u32::try_from(i).expect("body ordinal fits in file"),
            );
            let facts = jux_types::infer_body(db, body);
            for issue in &facts.diagnostics {
                let range = absolute(issue.range, anchor.base);
                let mut diagnostic = Diagnostic::new(
                    issue.code,
                    issue.severity,
                    &issue.message,
                    FileSpan::new(file_id, range),
                );
                if let Some(replacement) = &issue.replacement {
                    diagnostic.fixes.push(CodeFix::unsafe_fix(
                        "Compare values instead of reference identities",
                        vec![FileTextEdit::replace(file_id, range, replacement)],
                    ));
                }
                diagnostics.push(diagnostic);
            }
        }
        diagnostics
            .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
        diagnostics.dedup();
        let imports = if parse.ok() {
            jux_hir::import_usage(db, file, &root)
        } else {
            Vec::new()
        };
        FileSemanticReport {
            file_id,
            parse,
            diagnostics,
            imports,
            equals_hashcode_satisfied,
        }
    }
}

impl AnalysisSession<'_> {
    /// Physical bytecode work across all sessions on this host.
    pub fn workload_stats(&self) -> jux_db::WorkloadStats {
        self.db.workload_stats()
    }

    /// Real inference executions in this file across all revisions of the host.
    pub fn inferred_bodies(&self, file: FileId) -> usize {
        self.db.inferred_bodies(file)
    }

    /// Reuses central directories already opened by semantic queries.
    pub fn archives(&self) -> &jux_db::PhysicalArchiveCache {
        use jux_db::SourceDatabase as _;
        self.db.archive_cache()
    }
}

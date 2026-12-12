//! Context shared by rule checks during traversal.

use crate::{rule::RuleMeta, suppression::SuppressionIndex};
use jux_base::{FileId, Utf8Range};
use jux_diagnostics::{CodeFix, Diagnostic, FileSpan, Severity};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveRule {
    pub(crate) meta: &'static RuleMeta,
    pub(crate) severity: Severity,
    pub(crate) max: Option<usize>,
}

/// Intersect sorted, disjoint ranges, treating empty error ranges as points.
pub(crate) fn intersects_error(errors: &[Utf8Range], range: Utf8Range) -> bool {
    let index = errors.partition_point(|error| error.end() < range.start());
    errors
        .get(index)
        .is_some_and(|error| error.start() <= range.end())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ImportKind {
    Normal,
    Static,
    Module,
}

pub(crate) struct LintContext<'a> {
    pub(crate) source: &'a str,
    pub(crate) file_id: FileId,
    pub(crate) active: &'a FxHashMap<&'static str, ActiveRule>,
    pub(crate) suppression: &'a SuppressionIndex,
    pub(crate) errors: &'a [Utf8Range],
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) seen_imports: FxHashSet<(ImportKind, String)>,
}
impl LintContext<'_> {
    pub(crate) fn is_enabled(&self, code: &str) -> bool {
        self.active.contains_key(code)
    }
    pub(crate) fn threshold(&self, code: &str, default: usize) -> usize {
        self.active
            .get(code)
            .and_then(|rule| rule.max)
            .unwrap_or(default)
    }
    pub(crate) fn emit(
        &mut self,
        code: &'static str,
        range: Utf8Range,
        message: impl Into<String>,
        fix: Option<CodeFix>,
    ) {
        let Some(rule) = self.active.get(code) else {
            return;
        };
        if self
            .suppression
            .suppresses(range.start().as_usize(), rule.meta)
            || intersects_error(self.errors, range)
        {
            return;
        }
        let mut diagnostic = Diagnostic::new(
            code,
            rule.severity,
            message,
            FileSpan::new(self.file_id, range),
        );
        if let Some(fix) = fix
            && !fix
                .edits
                .iter()
                .any(|edit| intersects_error(self.errors, edit.edit.range))
        {
            diagnostic.fixes.push(fix);
        }
        self.diagnostics.push(diagnostic);
    }
}

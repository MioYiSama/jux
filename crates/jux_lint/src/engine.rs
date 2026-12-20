//! CST traversal and lint sessions.

use crate::{
    config::LintConfig,
    context::{ActiveRule, LintContext, intersects_error},
    rule::{RuleLevel, rules},
    suppression::SuppressionIndex,
};
use jux_base::{FileId, Utf8Range};
use jux_diagnostics::{Diagnostic, Severity};
use jux_syntax::{NodeCache, Parse, ParseMode, parse_with_cache};
use rustc_hash::FxHashMap;

/// Reusable parser cache for a worker thread.
#[derive(Debug, Default)]
pub struct LintSession {
    pub(crate) cache: NodeCache,
}
impl LintSession {
    /// Creates a new reusable lint session.
    pub fn new() -> Self {
        Self {
            cache: NodeCache::new(),
        }
    }
}

/// A lint engine with precompiled rule configuration and node dispatch.
#[derive(Debug, Clone)]
pub struct LintEngine {
    active: FxHashMap<&'static str, ActiveRule>,
    dispatch: Box<[bool]>,
    pub(crate) config: LintConfig,
}
impl LintEngine {
    /// Compiles an engine from the supplied configuration.
    pub fn new(config: &LintConfig) -> Self {
        let active: FxHashMap<_, _> = rules()
            .iter()
            .filter_map(|meta| {
                let severity = match config.level(meta) {
                    RuleLevel::Allow => return None,
                    RuleLevel::Info => Severity::Info,
                    RuleLevel::Warn => Severity::Warning,
                    RuleLevel::Error => Severity::Error,
                };
                let max = config
                    .rules
                    .get(meta.code)
                    .and_then(crate::config::RuleSetting::max);
                Some((
                    meta.code,
                    ActiveRule {
                        meta,
                        severity,
                        max,
                    },
                ))
            })
            .collect();
        let mut dispatch = vec![
            false;
            crate::rules::DISPATCH_KINDS
                .iter()
                .map(|kind| *kind as usize)
                .max()
                .unwrap_or(0)
                + 1
        ]
        .into_boxed_slice();
        for &kind in crate::rules::DISPATCH_KINDS {
            dispatch[kind as usize] = crate::rules::codes_for_kind(kind)
                .iter()
                .any(|code| active.contains_key(code));
        }
        Self {
            active,
            dispatch,
            config: config.clone(),
        }
    }
    /// Returns the effective configuration used by this engine.
    pub fn config(&self) -> &LintConfig {
        &self.config
    }

    /// Parses and checks one source file.
    pub fn lint(
        &self,
        session: &mut LintSession,
        file_id: FileId,
        source: &str,
    ) -> Vec<Diagnostic> {
        if self.active.is_empty() {
            return Vec::new();
        }
        let parsed = parse_with_cache(source, ParseMode::Full, &mut session.cache);
        self.lint_parsed(file_id, source, &parsed)
    }

    /// Runs syntax rules on the semantic report's existing parse, refining rules requiring proof.
    pub fn lint_with_semantic(
        &self,
        report: &jux_sema::FileSemanticReport,
        source: &str,
        file_id: FileId,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = self.lint_parsed(file_id, source, &report.parse);
        diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.code.as_str(),
                "suspicious/equals-without-hashcode"
                    | "style/java-lang-import"
                    | "style/same-package-import"
            )
        });
        diagnostics
    }

    /// Runs syntax-only rules on an existing full parse without reparsing.
    pub fn lint_parsed(&self, file_id: FileId, source: &str, parsed: &Parse) -> Vec<Diagnostic> {
        if self.active.is_empty() {
            return Vec::new();
        }
        let root = parsed.syntax();
        let (suppression, mut errors) = SuppressionIndex::new(&root, source, !parsed.ok());
        errors.extend(parsed.errors().iter().map(|e| e.range));
        errors.sort_unstable();
        let mut merged: Vec<Utf8Range> = Vec::with_capacity(errors.len());
        for range in errors {
            if let Some(last) = merged.last_mut()
                && range.start() <= last.end()
            {
                *last = Utf8Range::new(last.start(), last.end().max(range.end()));
            } else {
                merged.push(range);
            }
        }
        let mut ctx = LintContext {
            source,
            file_id,
            active: &self.active,
            suppression: &suppression,
            errors: &merged,
            diagnostics: Vec::new(),
            seen_imports: rustc_hash::FxHashSet::default(),
        };
        for node in root.descendants() {
            if self
                .dispatch
                .get(node.kind() as usize)
                .copied()
                .unwrap_or(false)
                && !intersects_error(&merged, node.full_range())
            {
                crate::rules::check(&node, &mut ctx);
            }
        }
        ctx.diagnostics
            .sort_by(|a, b| (a.primary_span.range, &a.code).cmp(&(b.primary_span.range, &b.code)));
        ctx.diagnostics
    }
}

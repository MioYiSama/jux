//! Atomic, conflict-free fix selection with syntax regression protection.

use crate::engine::{LintEngine, LintSession};
use jux_base::FileId;
use jux_diagnostics::{Applicability, CodeFix, Diagnostic, TextEdit, apply_text_edits};
use jux_syntax::{Parse, ParseMode, parse_with_cache};

/// Controls which automatic fixes may be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixPolicy {
    /// Apply only semantics-preserving fixes.
    SafeOnly,
    /// Also apply fixes that may alter semantics.
    IncludeUnsafe,
}
/// Rewritten source and diagnostics remaining after fixing.
#[derive(Debug, Clone)]
pub struct FixResult {
    /// Final source text.
    pub source: String,
    /// Diagnostics on the final source.
    pub diagnostics: Vec<Diagnostic>,
}
fn conflicts(a: &TextEdit, b: &TextEdit) -> bool {
    let (a1, a2) = (a.range.start(), a.range.end());
    let (b1, b2) = (b.range.start(), b.range.end());
    if a1 == a2 || b1 == b2 {
        a1 <= b2 && b1 <= a2
    } else {
        a1 < b2 && b1 < a2
    }
}
fn eligible(fix: &CodeFix, policy: FixPolicy, file: FileId) -> bool {
    (fix.applicability == Applicability::Safe
        || (policy == FixPolicy::IncludeUnsafe && fix.applicability == Applicability::Unsafe))
        && !fix.edits.is_empty()
        && fix.edits.iter().all(|e| e.file_id == file)
}
fn candidate(
    source: &str,
    edits: &[TextEdit],
    baseline: usize,
    session: &mut LintSession,
) -> Option<(String, Parse)> {
    let result = apply_text_edits(source, edits).ok()?;
    let parsed = parse_with_cache(&result, ParseMode::Full, &mut session.cache);
    (parsed.errors().len() <= baseline).then_some((result, parsed))
}
impl LintEngine {
    /// Applies compatible fixes for at most ten rounds and reports remaining diagnostics.
    pub fn fix(
        &self,
        session: &mut LintSession,
        file_id: FileId,
        source: &str,
        policy: FixPolicy,
    ) -> FixResult {
        let mut source = source.to_owned();
        let mut parsed = parse_with_cache(&source, ParseMode::Full, &mut session.cache);
        for _ in 0..10 {
            let diagnostics = self.lint_parsed(file_id, &source, &parsed);
            let mut candidates: Vec<(&str, &CodeFix)> = diagnostics
                .iter()
                .flat_map(|d| {
                    d.fixes
                        .iter()
                        .filter(move |f| eligible(f, policy, file_id))
                        .map(move |f| (d.code.as_ref(), f))
                })
                .collect();
            candidates.sort_by_key(|(code, fix)| {
                let range = fix.edits.iter().map(|e| e.edit.range).min();
                (range, *code)
            });
            let mut selected: Vec<Vec<TextEdit>> = Vec::new();
            let mut all: Vec<TextEdit> = Vec::new();
            for (_, fix) in candidates {
                let edits: Vec<TextEdit> = fix.edits.iter().map(|e| e.edit.clone()).collect();
                if edits.iter().enumerate().any(|(i, edit)| {
                    all.iter()
                        .chain(edits[..i].iter())
                        .any(|other| conflicts(edit, other))
                }) {
                    continue;
                }
                all.extend(edits.iter().cloned());
                selected.push(edits);
            }
            if all.is_empty() {
                return FixResult {
                    source,
                    diagnostics,
                };
            }
            let baseline = parsed.errors().len();
            let next = candidate(&source, &all, baseline, session).or_else(|| {
                let mut accepted = Vec::new();
                let mut result = None;
                for edits in selected {
                    let old_len = accepted.len();
                    accepted.extend(edits);
                    if let Some(next) = candidate(&source, &accepted, baseline, session) {
                        result = Some(next);
                    } else {
                        accepted.truncate(old_len);
                    }
                }
                result
            });
            let Some((next, next_parsed)) = next else {
                return FixResult {
                    source,
                    diagnostics,
                };
            };
            if next == source {
                return FixResult {
                    source,
                    diagnostics,
                };
            }
            source = next;
            parsed = next_parsed;
        }
        let diagnostics = self.lint_parsed(file_id, &source, &parsed);
        FixResult {
            source,
            diagnostics,
        }
    }
}
